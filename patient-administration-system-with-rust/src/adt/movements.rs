//! Part of [`super`]: movements.

use super::*;
use crate::db::sql::Transact;
use patient_administration_system_domain::jsonx::set as json_set;

impl AdtService {
    /// Transfer an admitted patient to a new bed.
    ///
    /// Transactional steps: end the active `BedAssignment`, free the old bed
    /// (status → `Cleaning`), lock and assert the new bed is `Available`,
    /// mark it `Occupied`, insert the new `BedAssignment` and the `Transfer`
    /// record, then write audit and outbox rows.
    pub async fn transfer(
        &self,
        admission_id: Uuid,
        new_bed_id: Uuid,
        ctx: &UserContext,
    ) -> Result<Transfer> {
        self.transfer_if_unchanged(admission_id, new_bed_id, None, ctx)
            .await
    }

    /// [`Self::transfer`], saying when it was (FR-281). `transferred_at` is the time used.
    pub async fn transfer_at(
        &self,
        admission_id: Uuid,
        new_bed_id: Uuid,
        when: When,
        ctx: &UserContext,
    ) -> Result<Transfer> {
        self.move_to_bed(admission_id, new_bed_id, None, when, ctx)
            .await
    }

    /// [`Self::transfer`] for a caller that read the admission (OFH-1): `expected` is the `updated_at` it saw.
    /// The admission's row is locked first; a different version is refused with `412`, changing nothing.
    /// Every successful movement moves the admission's `updated_at`.
    pub async fn transfer_if_unchanged(
        &self,
        admission_id: Uuid,
        new_bed_id: Uuid,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<Transfer> {
        self.move_to_bed(admission_id, new_bed_id, expected, When::Now, ctx)
            .await
    }

    /// [`Self::transfer_if_unchanged`] and [`Self::transfer_at`] together (FR-282).
    pub async fn move_to_bed(
        &self,
        admission_id: Uuid,
        new_bed_id: Uuid,
        expected: Option<jiff::Timestamp>,
        when: When,
        ctx: &UserContext,
    ) -> Result<Transfer> {
        let ctx_clone = ctx.clone();
        let res = self
            .db
            .in_txn::<_, Transfer>(|txn| {
                Box::pin(async move {
                    let adm =
                        AdmissionRepository::lock_and_bump_if_current(txn, admission_id, expected)
                            .await?;
                    let active_ba =
                        AdmissionRepository::find_active_by_encounter(txn, adm.encounter_id)
                            .await?
                            .ok_or_else(|| Error::not_found("no active bed assignment"))?;
                    let old_bed_id = active_ba.bed_id;
                    if old_bed_id == new_bed_id {
                        return Err(Error::validation("cannot transfer to the same bed"));
                    }

                    // Lock and verify the new bed is available.
                    let new_bed = BedRepository::select_for_update(txn, new_bed_id)
                        .await?
                        .ok_or_else(|| Error::not_found(format!("bed {new_bed_id}")))?;
                    if new_bed.status != BedStatus::Available {
                        return Err(Error::conflict(format!(
                            "bed {new_bed_id} is not available"
                        )));
                    }

                    // Release the old assignment and free the old bed.
                    let enc = Self::encounter_of(txn, &adm).await?;
                    let left =
                        AdmissionRepository::last_left(txn, enc.person_id, new_bed_id).await?;
                    let at = Self::happened_at(
                        when,
                        left.max(Some(active_ba.assigned_at)),
                        "is before the patient came to the bed they are in, or before the last patient left the new one",
                    )?;
                    AdmissionRepository::release_bed_assignment_at(txn, active_ba.id, at).await?;
                    Self::vacate_bed(txn, old_bed_id, &ctx_clone).await?;
                    BedRepository::update_status(txn, new_bed_id, BedStatus::Occupied).await?;

                    // New assignment + transfer record.
                    let mut new_ba = BedAssignment::new(adm.encounter_id, new_bed_id);
                    new_ba.assigned_at = at;
                    let _ = AdmissionRepository::create_bed_assignment(txn, &new_ba).await?;
                    let mut t = Transfer::new(admission_id, old_bed_id, new_bed_id);
                    t.transferred_at = at;
                    let t = AdmissionRepository::create_transfer(txn, &t).await?;

                    AuditLogRepository::log(
                        txn,
                        "admission",
                        admission_id,
                        "transfer",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&t)),
                        &ctx_clone,
                    )
                    .await?;
                    let mut payload = Self::stay_event(&enc, admission_id, Some(new_bed_id));
                    json_set(&mut payload, "from_bed_id", serde_json::json!(old_bed_id));
                    json_set(&mut payload, "to_bed_id", serde_json::json!(new_bed_id));
                    OutboxRepository::publish(txn, "EncounterTransferred", &payload).await?;

                    Ok(t)
                })
            })
            .await?;

        self.publisher
            .publish(DomainEvent::new(
                "EncounterTransferred",
                serde_json::json!({ "admission_id": admission_id }),
            ))
            .await
            .log_warn("in-process event");
        Ok(res)
    }

    /// Promote an ambulatory encounter to an inpatient admission
    /// (HL7 v2 ADT^A06 semantics): find the patient's currently-active
    /// Outpatient or Emergency encounter, allocate a bed, reclassify
    /// the encounter to `Inpatient`, advance the status to
    /// `InProgress` if still `Arrived`, and write a fresh
    /// `Admission` row + `BedAssignment` so subsequent ADT messages
    /// (transfer, discharge) can locate the new inpatient state.
    ///
    /// Transactional steps:
    /// 1. Hold the patient (409 if they already have a bed, FR-262), then
    ///    lock the destination bed (404 if missing; 409 if not `Available`).
    /// 2. Find the patient's most-recent active ambulatory encounter
    ///    (404 + AE if none).
    /// 3. Reclassify the encounter to `Inpatient` via
    ///    `EncounterRepository::set_class`.
    /// 4. If the encounter is still `Arrived`, advance to
    ///    `InProgress` via the regular state machine.
    /// 5. Flip the bed to `Occupied`.
    /// 6. Insert `BedAssignment` + `Admission`.
    /// 7. Write audit + outbox `EncounterPromotedToInpatient`.
    pub async fn change_to_inpatient(
        &self,
        person_id: Uuid,
        bed_id: Uuid,
        source: Option<&str>,
        ctx: &UserContext,
    ) -> Result<AdmissionResult> {
        self.change_to_inpatient_at(person_id, bed_id, source, When::Now, ctx)
            .await
    }

    /// [`Self::change_to_inpatient`], saying when it was (FR-282). `admitted_at` in the answer is the time used.
    pub async fn change_to_inpatient_at(
        &self,
        person_id: Uuid,
        bed_id: Uuid,
        source: Option<&str>,
        when: When,
        ctx: &UserContext,
    ) -> Result<AdmissionResult> {
        let ctx_clone = ctx.clone();
        let source_owned = source.map(std::string::ToString::to_string);
        let res = self
            .db
            .in_txn::<_, AdmissionResult>(|txn| {
                let source_for_txn = source_owned.clone();
                Box::pin(async move {
                    Self::hold_unadmitted_patient(txn, person_id).await?;
                    let bed = BedRepository::select_for_update(txn, bed_id)
                        .await?
                        .ok_or_else(|| Error::not_found(format!("bed {bed_id}")))?;
                    if bed.status != BedStatus::Available {
                        return Err(Error::conflict(format!(
                            "bed {bed_id} is not available (status={:?})",
                            bed.status
                        )));
                    }
                    let enc = EncounterRepository::find_latest_active_ambulatory_for_patient(
                        txn, person_id,
                    )
                    .await?
                    .ok_or_else(|| {
                        Error::not_found(format!(
                            "patient {person_id} has no active ambulatory encounter to promote"
                        ))
                    })?;
                    let left = AdmissionRepository::last_left(txn, person_id, bed_id).await?;
                    let at = Self::happened_at(
                        when,
                        left.max(Some(enc.period_start)),
                        "is before the visit began, before the patient's last stay ended, or before the last patient left that bed",
                    )?;
                    let enc =
                        EncounterRepository::set_class(txn, enc.id, EncounterClass::Inpatient)
                            .await?;
                    let enc = if enc.status == EncounterStatus::Arrived {
                        EncounterRepository::set_status(txn, enc.id, EncounterStatus::InProgress)
                            .await?
                    } else {
                        enc
                    };
                    BedRepository::update_status(txn, bed_id, BedStatus::Occupied).await?;
                    let mut ba = BedAssignment::new(enc.id, bed_id);
                    ba.assigned_at = at;
                    let ba = AdmissionRepository::create_bed_assignment(txn, &ba).await?;
                    let mut adm = Admission::new(enc.id, bed_id);
                    adm.admitted_at = at;
                    let adm = AdmissionRepository::create(txn, &adm).await?;
                    AuditLogRepository::log(
                        txn,
                        "encounter",
                        enc.id,
                        "change_to_inpatient",
                        None,
                        Some(serde_json::json!({
                            "admission_id": adm.id,
                            "admitted_at": adm.admitted_at,
                            "bed_id": bed_id,
                        })),
                        &ctx_clone,
                    )
                    .await?;
                    let mut payload = serde_json::json!({
                        "encounter_id": enc.id,
                        "person_id": person_id,
                        "bed_id": bed_id,
                        "admission_id": adm.id,
                    });
                    if let Some(s) = source_for_txn.as_deref() {
                        json_set(
                            &mut payload,
                            "source",
                            serde_json::Value::String(s.to_string()),
                        );
                    }
                    OutboxRepository::publish(txn, "EncounterPromotedToInpatient", &payload)
                        .await?;
                    Ok(AdmissionResult {
                        encounter: enc,
                        admission: adm,
                        bed_assignment: ba,
                    })
                })
            })
            .await?;
        let mut in_mem = serde_json::json!({
            "encounter_id": res.encounter.id,
            "admission_id": res.admission.id,
            "person_id": person_id,
            "bed_id": bed_id,
        });
        if let Some(s) = source_owned.as_deref() {
            json_set(
                &mut in_mem,
                "source",
                serde_json::Value::String(s.to_string()),
            );
        }
        self.publisher
            .publish(DomainEvent::new("EncounterPromotedToInpatient", in_mem))
            .await
            .log_warn("in-process event");
        Ok(res)
    }

    /// Demote an inpatient encounter to ambulatory (HL7 v2 ADT^A07
    /// semantics): release the bed assignment, reclassify the
    /// encounter from `Inpatient` to `Outpatient`, leave the
    /// encounter status as `InProgress` (the patient is still in
    /// active care — just no longer admitted to a bed). The
    /// `admissions` row is preserved as historical record.
    ///
    /// Transactional steps:
    /// 1. Load the admission (404 if missing).
    /// 2. Release the active `BedAssignment` (404 if none).
    /// 3. Flip bed → `Cleaning` (regular `Occupied → Cleaning`
    ///    transition, same as discharge).
    /// 4. Reclassify the encounter via `EncounterRepository::set_class`
    ///    to `Outpatient`.
    /// 5. Write audit + outbox `EncounterDemotedToOutpatient`.
    pub async fn change_to_outpatient(
        &self,
        admission_id: Uuid,
        source: Option<&str>,
        ctx: &UserContext,
    ) -> Result<Encounter> {
        self.change_to_outpatient_if_unchanged(admission_id, source, None, ctx)
            .await
    }

    /// [`Self::change_to_outpatient`] for a caller that read the admission (OFH-1): `expected` is the `updated_at` it saw.
    /// The admission's row is locked first; a different version is refused with `412`, changing nothing.
    /// Every successful movement moves the admission's `updated_at`.
    pub async fn change_to_outpatient_if_unchanged(
        &self,
        admission_id: Uuid,
        source: Option<&str>,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<Encounter> {
        let ctx_clone = ctx.clone();
        let source_owned = source.map(std::string::ToString::to_string);
        let res = self
            .db
            .in_txn::<_, Encounter>(|txn| {
                let source_for_txn = source_owned.clone();
                Box::pin(async move {
                    let adm =
                        AdmissionRepository::lock_and_bump_if_current(txn, admission_id, expected)
                            .await?;
                    let ba = AdmissionRepository::find_active_by_encounter(txn, adm.encounter_id)
                        .await?
                        .ok_or_else(|| {
                            Error::not_found(format!(
                                "admission {admission_id} has no active bed assignment"
                            ))
                        })?;
                    AdmissionRepository::release_bed_assignment(txn, ba.id).await?;
                    Self::vacate_bed(txn, ba.bed_id, &ctx_clone).await?;
                    let enc = EncounterRepository::set_class(
                        txn,
                        adm.encounter_id,
                        EncounterClass::Outpatient,
                    )
                    .await?;
                    AuditLogRepository::log(
                        txn,
                        "encounter",
                        enc.id,
                        "change_to_outpatient",
                        None,
                        Some(serde_json::json!({
                            "admission_id": admission_id,
                            "released_bed_id": ba.bed_id,
                        })),
                        &ctx_clone,
                    )
                    .await?;
                    let mut payload = serde_json::json!({
                        "encounter_id": enc.id,
                        "person_id": enc.person_id,
                        "admission_id": admission_id,
                        "released_bed_id": ba.bed_id,
                    });
                    if let Some(s) = source_for_txn.as_deref() {
                        json_set(
                            &mut payload,
                            "source",
                            serde_json::Value::String(s.to_string()),
                        );
                    }
                    OutboxRepository::publish(txn, "EncounterDemotedToOutpatient", &payload)
                        .await?;
                    Ok(enc)
                })
            })
            .await?;
        let mut in_mem = serde_json::json!({
            "encounter_id": res.id,
            "person_id": res.person_id,
            "admission_id": admission_id,
        });
        if let Some(s) = source_owned.as_deref() {
            json_set(
                &mut in_mem,
                "source",
                serde_json::Value::String(s.to_string()),
            );
        }
        self.publisher
            .publish(DomainEvent::new("EncounterDemotedToOutpatient", in_mem))
            .await
            .log_warn("in-process event");
        Ok(res)
    }

    /// Cancel a wrong transfer (HL7 v2 ADT^A12 semantics): restore the
    /// patient to the bed they occupied before the most-recent transfer.
    ///
    /// Transactional steps: load the admission, find the most-recent
    /// `Transfer` row for it (404 if none), release the currently-active
    /// `BedAssignment` (must be on the transfer's `to_bed`), lock the
    /// original `from_bed` (must be `Available` or `Cleaning` — anything
    /// else means another patient now owns it and we can't undo the
    /// transfer), flip the destination bed back to `Cleaning` and the
    /// origin bed back to `Occupied` via the `_unchecked` helpers (the
    /// `Cleaning → Occupied` transition is outside the regular state-
    /// machine flow, same exception documented in spec.md §6.4 for A13),
    /// insert a new active `BedAssignment` on the original bed, delete
    /// the cancelled `Transfer` row (the `transfers` table is
    /// operational, not append-only — same as `discharges` for A13),
    /// write audit + outbox, commit.
    pub async fn cancel_transfer(
        &self,
        admission_id: Uuid,
        source: Option<&str>,
        ctx: &UserContext,
    ) -> Result<Admission> {
        self.cancel_transfer_if_unchanged(admission_id, source, None, ctx)
            .await
    }

    /// [`Self::cancel_transfer`] for a caller that read the admission (OFH-1): `expected` is the `updated_at` it saw.
    /// The admission's row is locked first; a different version is refused with `412`, changing nothing.
    /// Every successful movement moves the admission's `updated_at`.
    pub async fn cancel_transfer_if_unchanged(
        &self,
        admission_id: Uuid,
        source: Option<&str>,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<Admission> {
        let ctx_clone = ctx.clone();
        let source_owned = source.map(std::string::ToString::to_string);
        let res = self
            .db
            .in_txn::<_, Admission>(|txn| {
                let source_for_txn = source_owned.clone();
                Box::pin(async move {
                    let adm = AdmissionRepository::lock_and_bump_if_current(txn, admission_id, expected).await?;

                    let last = AdmissionRepository::find_latest_transfer_for_admission(
                        txn,
                        admission_id,
                    )
                    .await?
                    .ok_or_else(|| {
                        Error::not_found(format!(
                            "admission {admission_id} has no transfer to cancel"
                        ))
                    })?;
                    let from_bed_id = last.from_bed_id;
                    let to_bed_id = last.to_bed_id;

                    // Release the currently-active assignment (which the
                    // application invariants put on `to_bed_id`).
                    let active = AdmissionRepository::find_active_by_encounter(
                        txn,
                        adm.encounter_id,
                    )
                    .await?
                    .ok_or_else(|| Error::not_found("no active bed assignment"))?;
                    if active.bed_id != to_bed_id {
                        return Err(Error::conflict(format!(
                            "active bed_assignment is on {} but latest transfer landed on {to_bed_id}; refusing to cancel-transfer",
                            active.bed_id
                        )));
                    }

                    // Lock the origin bed. Same constraint as A13: it must
                    // still be Available or Cleaning. Anything else means
                    // someone else is now there.
                    let from_bed = BedRepository::select_for_update(txn, from_bed_id)
                        .await?
                        .ok_or_else(|| Error::not_found(format!("bed {from_bed_id}")))?;
                    if !matches!(from_bed.status, BedStatus::Available | BedStatus::Cleaning) {
                        return Err(Error::conflict(format!(
                            "origin bed {from_bed_id} is in status {:?}; cannot cancel transfer",
                            from_bed.status
                        )));
                    }

                    AdmissionRepository::release_bed_assignment(txn, active.id).await?;

                    // Flip beds: to_bed → Cleaning (regular Occupied →
                    // Cleaning is legal but the patient just left so this
                    // is the natural post-state); from_bed → Occupied via
                    // the unchecked helper (Cleaning → Occupied is not in
                    // the regular state-machine flow).
                    Self::vacate_bed(txn, to_bed_id, &ctx_clone).await?;
                    BedRepository::set_status_unchecked(txn, from_bed_id, BedStatus::Occupied)
                        .await?;

                    let ba = BedAssignment::new(adm.encounter_id, from_bed_id);
                    let _ = AdmissionRepository::create_bed_assignment(txn, &ba).await?;

                    let deleted =
                        AdmissionRepository::delete_transfer(txn, last.id).await?;
                    if deleted == 0 {
                        return Err(Error::not_found(format!(
                            "transfer {} disappeared mid-transaction",
                            last.id
                        )));
                    }

                    AuditLogRepository::log(
                        txn,
                        "admission",
                        admission_id,
                        "cancel_transfer",
                        None,
                        Some(serde_json::json!({
                            "transfer_id": last.id,
                            "from_bed_id": from_bed_id,
                            "to_bed_id": to_bed_id,
                        })),
                        &ctx_clone,
                    )
                    .await?;
                    let enc = Self::encounter_of(txn, &adm).await?;
                    let mut payload = Self::stay_event(&enc, admission_id, Some(from_bed_id));
                    json_set(&mut payload, "from_bed_id", serde_json::json!(from_bed_id));
                    json_set(&mut payload, "to_bed_id", serde_json::json!(to_bed_id));
                    if let Some(s) = source_for_txn.as_deref() {
                        json_set(&mut payload, "source", serde_json::Value::String(s.to_string()));
                    }
                    OutboxRepository::publish(txn, "EncounterTransferCancelled", &payload)
                        .await?;

                    Ok(adm)
                })
            })
.await?;

        let mut in_mem = serde_json::json!({
            "admission_id": admission_id,
            "encounter_id": res.encounter_id,
        });
        if let Some(s) = source_owned.as_deref() {
            json_set(
                &mut in_mem,
                "source",
                serde_json::Value::String(s.to_string()),
            );
        }
        self.publisher
            .publish(DomainEvent::new("EncounterTransferCancelled", in_mem))
            .await
            .log_warn("in-process event");
        Ok(res)
    }
}
