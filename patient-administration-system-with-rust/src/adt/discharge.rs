//! Part of [`super`]: discharge.

use super::*;
use crate::db::sql::Transact;
use patient_administration_system_domain::jsonx::set as json_set;

impl AdtService {
    /// Cancel a wrong discharge (HL7 v2 ADT^A13 semantics): reinstate the
    /// admission, put the patient back in the original bed.
    ///
    /// Transactional steps: load the admission + discharge, locate the
    /// most-recently-released `BedAssignment` for the encounter, lock the
    /// original bed (must be in `Available` or `Cleaning` — anything else
    /// means another patient now owns it and we can't undo the discharge),
    /// delete the `discharges` row, force-flip the bed to `Occupied`,
    /// force-set the encounter back to `InProgress`, insert a new active
    /// `BedAssignment`, write audit + outbox, commit.
    ///
    /// **State-machine bypass.** Both the encounter (`Finished` is normally
    /// terminal) and the bed (`Cleaning → Occupied` is not in the regular
    /// flow) are forced via the `_unchecked` repository helpers; this is
    /// the explicit exception documented in spec.md §6.4. Every other
    /// write path keeps using the state-machine-guarded helpers.
    pub async fn cancel_discharge(
        &self,
        admission_id: Uuid,
        ctx: &UserContext,
    ) -> Result<Admission> {
        self.cancel_discharge_if_unchanged(admission_id, None, ctx)
            .await
    }

    /// [`Self::cancel_discharge`] for a caller that read the admission (OFH-1): `expected` is the `updated_at` it saw.
    /// The admission's row is locked first; a different version is refused with `412`, changing nothing.
    /// Every successful movement moves the admission's `updated_at`.
    pub async fn cancel_discharge_if_unchanged(
        &self,
        admission_id: Uuid,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<Admission> {
        let ctx_clone = ctx.clone();
        let res = self
            .db
            .in_txn::<_, Admission>(|txn| {
                Box::pin(async move {
                    let adm =
                        AdmissionRepository::lock_and_bump_if_current(txn, admission_id, expected)
                            .await?;

                    let prior_ba = AdmissionRepository::find_latest_bed_assignment_for_encounter(
                        txn,
                        adm.encounter_id,
                    )
                    .await?
                    .ok_or_else(|| {
                        Error::not_found(format!(
                            "encounter {} has no bed_assignment history",
                            adm.encounter_id
                        ))
                    })?;
                    let bed_id = prior_ba.bed_id;

                    // Physically remove the discharge row. The `discharges`
                    // table is operational (no soft-delete on it per
                    // spec.md §5). First, so a stay that never ended is told so;
                    // a refusal below undoes it.
                    let deleted = AdmissionRepository::delete_discharge(txn, admission_id).await?;
                    if deleted == 0 {
                        return Err(Error::not_found(format!(
                            "admission {admission_id} has no discharge to cancel"
                        )));
                    }

                    // They may have been admitted again since (FR-262).
                    let enc = Self::encounter_of(txn, &adm).await?;
                    Self::hold_unadmitted_patient(txn, enc.person_id).await?;

                    // Lock the original bed. Allowed reinstatement states
                    // are Available (cleaned + ready) or Cleaning (just
                    // released, no one else has taken it). Occupied means
                    // somebody else is now in it; Reserved / OutOfService
                    // mean the bed is otherwise spoken for.
                    let bed = BedRepository::select_for_update(txn, bed_id)
                        .await?
                        .ok_or_else(|| Error::not_found(format!("bed {bed_id}")))?;
                    if !matches!(bed.status, BedStatus::Available | BedStatus::Cleaning) {
                        return Err(Error::conflict(format!(
                            "bed {bed_id} is in status {:?}; cannot reinstate admission",
                            bed.status
                        )));
                    }

                    // Force the bed and encounter back to their pre-discharge
                    // states. Both transitions are outside the regular
                    // state-machine flow.
                    BedRepository::set_status_unchecked(txn, bed_id, BedStatus::Occupied).await?;
                    EncounterRepository::set_status_unchecked(
                        txn,
                        adm.encounter_id,
                        EncounterStatus::InProgress,
                    )
                    .await?;
                    EncounterRepository::set_period_end(txn, adm.encounter_id, None).await?;

                    // New active bed_assignment for the original bed. The
                    // partial unique indexes ux_bed_assignments_active_bed
                    // and ux_bed_assignments_active_encounter guarantee we
                    // can only do this when no other one is active.
                    let ba = BedAssignment::new(adm.encounter_id, bed_id);
                    let _ = AdmissionRepository::create_bed_assignment(txn, &ba).await?;

                    AuditLogRepository::log(
                        txn,
                        "admission",
                        admission_id,
                        "cancel_discharge",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&adm)),
                        &ctx_clone,
                    )
                    .await?;
                    let mut payload = Self::stay_event(&enc, admission_id, Some(bed_id));
                    json_set(&mut payload, "reason", serde_json::json!("hl7v2_a13"));
                    OutboxRepository::publish(txn, "EncounterDischargeCancelled", &payload).await?;

                    Ok(adm)
                })
            })
            .await?;

        self.publisher
            .publish(DomainEvent::new(
                "EncounterDischargeCancelled",
                serde_json::json!({
                    "admission_id": admission_id,
                    "encounter_id": res.encounter_id,
                }),
            ))
            .await
            .log_warn("in-process event");
        Ok(res)
    }

    /// Discharge an admitted patient.
    ///
    /// Transactional steps: finish the encounter, release the active bed
    /// assignment (if any), free the bed whatever its state (FR-266), insert
    /// the `Discharge` record, record when the encounter ended (FR-269), and write audit and outbox rows.
    pub async fn discharge(&self, admission_id: Uuid, ctx: &UserContext) -> Result<Discharge> {
        self.discharge_if_unchanged(admission_id, None, ctx).await
    }

    /// [`Self::discharge`], saying when it was (FR-281). `discharged_at` is the time used.
    pub async fn discharge_at(
        &self,
        admission_id: Uuid,
        when: When,
        ctx: &UserContext,
    ) -> Result<Discharge> {
        self.end_stay(admission_id, None, when, ctx).await
    }

    /// [`Self::discharge`] for a caller that read the admission (OFH-1): `expected` is the `updated_at` it saw.
    /// The admission's row is locked first; a different version is refused with `412`, changing nothing.
    /// Every successful movement moves the admission's `updated_at`.
    pub async fn discharge_if_unchanged(
        &self,
        admission_id: Uuid,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<Discharge> {
        self.end_stay(admission_id, expected, When::Now, ctx).await
    }

    /// [`Self::discharge_if_unchanged`] and [`Self::discharge_at`] together (FR-282).
    pub async fn end_stay(
        &self,
        admission_id: Uuid,
        expected: Option<jiff::Timestamp>,
        when: When,
        ctx: &UserContext,
    ) -> Result<Discharge> {
        let ctx_clone = ctx.clone();
        let res = self
            .db
            .in_txn::<_, Discharge>(|txn| {
                Box::pin(async move {
                    let adm =
                        AdmissionRepository::lock_and_bump_if_current(txn, admission_id, expected)
                            .await?;

                    // End the encounter.
                    let enc = EncounterRepository::set_status(
                        txn,
                        adm.encounter_id,
                        EncounterStatus::Finished,
                    )
                    .await?;

                    // The bed they leave from; the last one they had if they have none now.
                    let last = AdmissionRepository::find_latest_bed_assignment_for_encounter(
                        txn,
                        adm.encounter_id,
                    )
                    .await?;
                    let last_bed_id = last.as_ref().map(|ba| ba.bed_id);
                    let in_bed = last.map(|ba| ba.released_at.unwrap_or(ba.assigned_at));
                    let at = Self::happened_at(
                        when,
                        in_bed.max(Some(adm.admitted_at)),
                        "is before the patient came to the bed they are in",
                    )?;

                    // Release the active bed assignment (if any) and free
                    // the bed.
                    if let Some(ba) =
                        AdmissionRepository::find_active_by_encounter(txn, adm.encounter_id).await?
                    {
                        AdmissionRepository::release_bed_assignment_at(txn, ba.id, at).await?;
                        Self::vacate_bed(txn, ba.bed_id, &ctx_clone).await?;
                    }

                    let mut d = Discharge::new(admission_id);
                    d.discharged_at = at;
                    let d = AdmissionRepository::create_discharge(txn, &d).await?;
                    EncounterRepository::set_period_end(
                        txn,
                        adm.encounter_id,
                        Some(d.discharged_at),
                    )
                    .await?;

                    AuditLogRepository::log(
                        txn,
                        "admission",
                        admission_id,
                        "discharge",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&d)),
                        &ctx_clone,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "EncounterDischarged",
                        &Self::stay_event(&enc, admission_id, last_bed_id),
                    )
                    .await?;

                    Ok(d)
                })
            })
            .await?;

        self.publisher
            .publish(DomainEvent::new(
                "EncounterDischarged",
                serde_json::json!({ "admission_id": admission_id }),
            ))
            .await
            .log_warn("in-process event");
        Ok(res)
    }
}
