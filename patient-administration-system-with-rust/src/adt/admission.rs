//! Part of [`super`]: admission.

use super::*;
use crate::db::sql::Transact;
use patient_administration_system_domain::jsonx::set as json_set;

impl AdtService {
    /// Admit a patient to a bed.
    ///
    /// Transactional steps:
    ///
    /// 1. Hold the patient and refuse if they already have a bed (FR-262).
    /// 2. `SELECT … FOR UPDATE` the target bed; assert `Bed.status == Available`.
    /// 3. Create the `Encounter` (Inpatient, status transitions
    ///    Planned → Arrived → InProgress).
    /// 4. Flip the bed to `Occupied`.
    /// 5. Insert the `BedAssignment` and `Admission` rows.
    /// 6. Write audit and outbox rows.
    /// 7. Commit. After commit, publish a best-effort `EncounterAdmitted`
    ///    event via the configured publisher.
    pub async fn admit(
        &self,
        person_id: Uuid,
        bed_id: Uuid,
        ctx: &UserContext,
    ) -> Result<AdmissionResult> {
        self.admit_at(person_id, bed_id, None, ctx).await
    }

    /// [`Self::admit`] when another system says when it was (FR-281). `admitted_at` in the answer is the time used.
    pub async fn admit_at(
        &self,
        person_id: Uuid,
        bed_id: Uuid,
        at: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<AdmissionResult> {
        let ctx = ctx.clone();
        let res = self
            .db
            .in_txn::<_, AdmissionResult>(|txn| {
                Box::pin(async move { Self::admit_tx(txn, person_id, bed_id, at, &ctx).await })
            })
            .await?;
        self.publish_admitted(&res).await;
        Ok(res)
    }

    /// [`Self::admit`] inside the caller's transaction, so that a FHIR Bundle can roll an admission back.
    /// The caller publishes with [`Self::publish_admitted`] after it commits.
    pub(crate) async fn admit_tx(
        txn: &crate::db::sql::Txn,
        person_id: Uuid,
        bed_id: Uuid,
        at: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<AdmissionResult> {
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

        let left = AdmissionRepository::last_left(txn, person_id, bed_id).await?;
        let at = Self::happened_at(at, left);

        // Create encounter and advance status to InProgress.
        let mut enc = Encounter::new(person_id, EncounterClass::Inpatient);
        enc.period_start = at;
        enc.status = enc.status.try_transition_to(EncounterStatus::Arrived)?;
        enc.status = enc.status.try_transition_to(EncounterStatus::InProgress)?;
        let enc = EncounterRepository::create(txn, &enc).await?;

        // Mark bed Occupied.
        BedRepository::update_status(txn, bed_id, BedStatus::Occupied).await?;

        // Insert the active bed assignment.
        let mut ba = BedAssignment::new(enc.id, bed_id);
        ba.assigned_at = at;
        let ba = AdmissionRepository::create_bed_assignment(txn, &ba).await?;

        // Insert the admission record.
        let mut adm = Admission::new(enc.id, bed_id);
        adm.admitted_at = at;
        let adm = AdmissionRepository::create(txn, &adm).await?;

        // Audit + outbox in the same transaction.
        AuditLogRepository::log(
            txn,
            "encounter",
            enc.id,
            "admit",
            None,
            Some(patient_administration_system_domain::jsonx::snapshot(&enc)),
            ctx,
        )
        .await?;
        OutboxRepository::publish(
            txn,
            "EncounterAdmitted",
            &Self::stay_event(&enc, adm.id, Some(bed_id)),
        )
        .await?;

        Ok(AdmissionResult {
            encounter: enc,
            admission: adm,
            bed_assignment: ba,
        })
    }

    /// Best-effort publish after commit. The outbox row is the durable record; this is a convenience for
    /// in-process consumers.
    pub(crate) async fn publish_admitted(&self, res: &AdmissionResult) {
        self.publisher
            .publish(DomainEvent::new(
                "EncounterAdmitted",
                serde_json::json!({
                    "encounter_id": res.encounter.id,
                    "admission_id": res.admission.id,
                }),
            ))
            .await
            .log_warn("in-process event");
    }

    /// Pre-admit a patient (HL7 v2 ADT^A05 semantics): reserve a bed and
    /// create a `Planned`-status inpatient encounter without actually
    /// admitting the patient yet.
    ///
    /// Transactional steps: lock the destination bed (must be
    /// `Available`), flip it to `Reserved` via the regular state-machine
    /// transition (`Available → Reserved` is legal), create an
    /// `Encounter` in `Planned` status, write audit + outbox, commit.
    ///
    /// Unlike `admit`, this does *not* create an `Admission` row or a
    /// `BedAssignment` — the patient isn't physically in the bed yet.
    /// The bed reservation is tracked only via the bed's `Reserved`
    /// status. A subsequent ADT^A01 admit for the same patient is
    /// expected to land on a different code path that's aware of the
    /// pre-existing planned encounter (future work).
    pub async fn pre_admit(
        &self,
        person_id: Uuid,
        bed_id: Uuid,
        source: Option<&str>,
        ctx: &UserContext,
    ) -> Result<Encounter> {
        self.pre_admit_held(person_id, bed_id, source, None, ctx)
            .await
    }

    /// [`Self::pre_admit`] with a hold time (OFH-4): `hold_minutes` says how long the bed stays reserved, then
    /// [`Self::release_expired_holds`] gives it back. `None` uses `PAS_BED_HOLD_MINUTES`; if that is 0 or unset
    /// the hold does not expire. The reservation records who it is for and who made it.
    pub async fn pre_admit_held(
        &self,
        person_id: Uuid,
        bed_id: Uuid,
        source: Option<&str>,
        hold_minutes: Option<i64>,
        ctx: &UserContext,
    ) -> Result<Encounter> {
        let expires_in = Self::hold_for(hold_minutes)?;
        let ctx_clone = ctx.clone();
        let source_owned = source.map(std::string::ToString::to_string);
        let res = self
            .db
            .in_txn::<_, Encounter>(|txn| {
                let source_for_txn = source_owned.clone();
                Box::pin(async move {
                    let bed = BedRepository::select_for_update(txn, bed_id)
                        .await?
                        .ok_or_else(|| Error::not_found(format!("bed {bed_id}")))?;
                    if bed.status != BedStatus::Available {
                        return Err(Error::conflict(format!(
                            "bed {bed_id} is not available for pre-admit (status={:?})",
                            bed.status
                        )));
                    }
                    BedRepository::update_status(txn, bed_id, BedStatus::Reserved).await?;
                    let enc = Encounter::new(person_id, EncounterClass::Inpatient);
                    let enc = EncounterRepository::create(txn, &enc).await?;
                    Self::open_reservation(
                        txn,
                        bed_id,
                        person_id,
                        enc.id,
                        expires_in,
                        ctx_clone.user_id.as_deref(),
                    )
                    .await?;
                    AuditLogRepository::log(
                        txn,
                        "encounter",
                        enc.id,
                        "pre_admit",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&enc)),
                        &ctx_clone,
                    )
                    .await?;
                    let mut payload = serde_json::json!({
                        "encounter_id": enc.id,
                        "person_id": person_id,
                        "bed_id": bed_id,
                    });
                    if let Some(s) = source_for_txn.as_deref() {
                        json_set(
                            &mut payload,
                            "source",
                            serde_json::Value::String(s.to_string()),
                        );
                    }
                    OutboxRepository::publish(txn, "EncounterPreAdmitted", &payload).await?;
                    Ok(enc)
                })
            })
            .await?;

        self.publisher
            .publish(DomainEvent::new(
                "EncounterPreAdmitted",
                serde_json::json!({
                    "encounter_id": res.id,
                    "person_id": person_id,
                    "bed_id": bed_id,
                }),
            ))
            .await
            .log_warn("in-process event");
        Ok(res)
    }

    /// Cancel a pre-admission (HL7 v2 ADT^A38 semantics): release the
    /// bed reservation and cancel the Planned inpatient encounter.
    ///
    /// Transactional steps: lock the bed (must be `Reserved` — anything
    /// else means the reservation already advanced or never existed),
    /// find the encounter the bed's hold records (409 if it is held for someone
    /// else; with no hold, the patient's most-recent Planned inpatient
    /// encounter, 404 if none), flip bed → `Available` via the regular state-
    /// machine transition (`Reserved → Available` is legal), set the
    /// encounter status → `Cancelled` via the regular state machine
    /// (`Planned → Cancelled` is legal; one no longer Planned is left as it is),
    /// write audit + outbox, commit.
    pub async fn cancel_pre_admit(
        &self,
        person_id: Uuid,
        bed_id: Uuid,
        source: Option<&str>,
        ctx: &UserContext,
    ) -> Result<Encounter> {
        let ctx_clone = ctx.clone();
        let source_owned = source.map(std::string::ToString::to_string);
        let res = self
            .db
            .in_txn::<_, Encounter>(|txn| {
                let source_for_txn = source_owned.clone();
                Box::pin(async move {
                    let bed = BedRepository::select_for_update(txn, bed_id)
                        .await?
                        .ok_or_else(|| Error::not_found(format!("bed {bed_id}")))?;
                    if bed.status != BedStatus::Reserved {
                        return Err(Error::conflict(format!(
                            "bed {bed_id} is in status {:?}; expected Reserved for cancel-pre-admit",
                            bed.status
                        )));
                    }
                    let (enc, planned) =
                        Self::pre_admitted_encounter(txn, bed_id, person_id).await?;
                    BedRepository::update_status(txn, bed_id, BedStatus::Available).await?;
                    // As the expiry sweep does: an encounter that has moved on is a real one and stays.
                    let enc = if planned {
                        EncounterRepository::set_status(txn, enc.id, EncounterStatus::Cancelled)
                            .await?
                    } else {
                        enc
                    };
                    Self::close_reservation(txn, bed_id, super::reservations::ReleaseReason::Cancelled, ctx_clone.user_id.as_deref())
                        .await?;
                    AuditLogRepository::log(
                        txn,
                        "encounter",
                        enc.id,
                        "cancel_pre_admit",
                        None,
                        Some(serde_json::json!({
                            "person_id": person_id,
                            "bed_id": bed_id,
                        })),
                        &ctx_clone,
                    )
                    .await?;
                    let mut payload = serde_json::json!({
                        "encounter_id": enc.id,
                        "person_id": person_id,
                        "bed_id": bed_id,
                    });
                    if let Some(s) = source_for_txn.as_deref() {
                        json_set(&mut payload, "source", serde_json::Value::String(s.to_string()));
                    }
                    OutboxRepository::publish(txn, "EncounterPreAdmitCancelled", &payload).await?;
                    Ok(enc)
                })
            })
.await?;

        let mut in_mem = serde_json::json!({
            "encounter_id": res.id,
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
            .publish(DomainEvent::new("EncounterPreAdmitCancelled", in_mem))
            .await
            .log_warn("in-process event");
        Ok(res)
    }

    /// Cancel a wrong admission (HL7 v2 ADT^A11 semantics).
    ///
    /// Transactional steps: load the admission, release the active
    /// `BedAssignment` (if any), free the bed (to `Cleaning`, or out of
    /// service if it was waiting to close, FR-266; operators can mark it
    /// `Available` if no cleaning is actually required), force the encounter
    /// to `Cancelled` (allowed from `InProgress` by the regular state
    /// machine), write audit + outbox, commit. The `admissions` row is
    /// preserved so the cancelled admission is still visible in the
    /// patient's history.
    pub async fn cancel_admission(
        &self,
        admission_id: Uuid,
        reason: Option<&str>,
        ctx: &UserContext,
    ) -> Result<Admission> {
        self.cancel_admission_if_unchanged(admission_id, reason, None, ctx)
            .await
    }

    /// [`Self::cancel_admission`] for a caller that read the admission (OFH-1): `expected` is the `updated_at` it saw.
    /// The admission's row is locked first; a different version is refused with `412`, changing nothing.
    /// Every successful movement moves the admission's `updated_at`.
    pub async fn cancel_admission_if_unchanged(
        &self,
        admission_id: Uuid,
        reason: Option<&str>,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<Admission> {
        let ctx_clone = ctx.clone();
        let reason_owned = reason.map(std::string::ToString::to_string);
        let res = self
            .db
            .in_txn::<_, Admission>(|txn| {
                let reason_for_txn = reason_owned.clone();
                Box::pin(async move {
                    let adm =
                        AdmissionRepository::lock_and_bump_if_current(txn, admission_id, expected)
                            .await?;

                    // Release the active bed assignment (if any) and free
                    // the bed.
                    let freed_bed_id = if let Some(ba) =
                        AdmissionRepository::find_active_by_encounter(txn, adm.encounter_id).await?
                    {
                        AdmissionRepository::release_bed_assignment(txn, ba.id).await?;
                        Self::vacate_bed(txn, ba.bed_id, &ctx_clone).await?;
                        Some(ba.bed_id)
                    } else {
                        None
                    };

                    // Move the encounter to Cancelled. This goes through the
                    // regular state machine — Planned/Arrived/InProgress/
                    // OnLeave all permit a transition to Cancelled.
                    let enc = EncounterRepository::set_status(
                        txn,
                        adm.encounter_id,
                        EncounterStatus::Cancelled,
                    )
                    .await?;

                    AuditLogRepository::log(
                        txn,
                        "admission",
                        admission_id,
                        "cancel_admit",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&adm)),
                        &ctx_clone,
                    )
                    .await?;
                    let mut payload = Self::stay_event(&enc, admission_id, freed_bed_id);
                    if let Some(r) = reason_for_txn.as_deref() {
                        json_set(
                            &mut payload,
                            "reason",
                            serde_json::Value::String(r.to_string()),
                        );
                    }
                    OutboxRepository::publish(txn, "EncounterCancelled", &payload).await?;

                    Ok(adm)
                })
            })
            .await?;

        let mut in_mem = serde_json::json!({
            "admission_id": admission_id,
            "encounter_id": res.encounter_id,
        });
        if let Some(r) = reason_owned.as_deref() {
            json_set(
                &mut in_mem,
                "reason",
                serde_json::Value::String(r.to_string()),
            );
        }
        self.publisher
            .publish(DomainEvent::new("EncounterCancelled", in_mem))
            .await
            .log_warn("in-process event");
        Ok(res)
    }
}
