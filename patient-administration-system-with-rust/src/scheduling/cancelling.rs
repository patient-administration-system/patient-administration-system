//! Part of [`super`]: cancelling.

use super::*;
use crate::communication::ladder::CallReason;
use crate::db::repositories::placer_id::PlacerIdRepository;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt, Transact};
use crate::models::appointment::Modality;

impl SchedulingService {
    /// Cancel an appointment, free its slot, and record the facts of CAP-1.
    pub(crate) async fn cancel_tx(
        txn: &crate::db::sql::Txn,
        appointment_id: Uuid,
        details: CancelDetails,
        ctx: &UserContext,
    ) -> Result<Appointment> {
        // Under its lock: the whole row is written back, so a change made since it was read would be undone (NFR-27).
        let mut appt = AppointmentRepository::lock_if_current(txn, appointment_id, None).await?;
        appt.status = appt
            .status
            .try_transition_to(AppointmentStatus::Cancelled)?;
        let now = jiff::Timestamp::now();
        appt.cancellation_reason = Some(
            details
                .legacy_reason
                .unwrap_or_else(|| details.cancelled_by.legacy_reason()),
        );
        appt.cancelled_at = Some(now);
        appt.cancelled_by = Some(details.cancelled_by);
        appt.barrier_code = details.barrier_code;
        appt.notice_days = Some(notice_days(now, appt.start_datetime));
        appt.updated_at = now;
        let appt = AppointmentRepository::update(txn, &appt).await?;
        let free_again = match appt.slot_id {
            Some(slot_id) => Self::leave_slot(txn, slot_id).await?,
            None => false,
        };
        // A cancelled booking puts the patient back on the waiting list. It never removes them.
        Self::reopen_referral(txn, appt.id, ctx).await?;
        Self::sync_waitlist(txn, &appt, WaitlistStatus::Waiting, ctx).await?;
        if let Some(class) = appt.release_class.filter(|_| free_again) {
            crate::standby::record_release(txn, &appt, class).await?;
        }
        crate::interpreter::on_cancelled(txn, appt.id).await?;
        // Why, as a code a report can group by: the barrier the patient gave, else who ended it (CAP-6).
        let reason = match (details.legacy_reason, details.barrier_code) {
            (Some(CancellationReason::Rescheduled), _) => "rescheduled".to_string(),
            (_, Some(b)) => b.as_str().to_string(),
            _ => format!("{}_cancelled", enum_name(&details.cancelled_by)),
        };
        AuditLogRepository::log_with(
            txn,
            "appointment",
            appt.id,
            "cancel",
            None,
            Some(patient_administration_system_domain::jsonx::snapshot(&appt)),
            Some(&reason),
            Some(serde_json::json!({
                "cancelled_by": details.cancelled_by,
                "barrier_code": details.barrier_code,
                "notice_days": appt.notice_days,
                "release_class": appt.release_class,
            })),
            ctx,
        )
        .await?;
        OutboxRepository::publish(
            txn,
            "AppointmentCancelled",
            &serde_json::json!({
                "appointment_id": appt.id,
                "slot_id": appt.slot_id,
                "start_datetime": appt.start_datetime,
                "cancelled_by": appt.cancelled_by,
                "barrier_code": appt.barrier_code,
                "notice_days": appt.notice_days,
                "release_class": appt.release_class,
            }),
        )
        .await?;
        Ok(appt)
    }

    /// Move a patient from `appointment_id` to `new_slot_id`: the old appointment is released as
    /// `rescheduled` and the new one booked, inside a savepoint, so a refusal leaves the patient exactly
    /// where they were even when the caller commits its transaction to record the refusal. Some checks (the
    /// room, another patient's hold) are made only while booking, after the release. The new appointment
    /// keeps the referral and the waiting-list entry of the old one. Returns `(old, new)`.
    pub(crate) async fn rebook_tx(
        txn: &crate::db::sql::Txn,
        appointment_id: Uuid,
        new_slot_id: Uuid,
        ctx: &UserContext,
    ) -> Result<(Appointment, Appointment)> {
        let old = AppointmentRepository::find_by_id(txn, appointment_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("appointment {appointment_id}")))?;
        // The patient first and then the appointment, and before the new slot, in the order `book_inner` takes them.
        AppointmentRepository::lock_patient(txn, old.person_id).await?;
        let old = AppointmentRepository::lock_if_current(txn, appointment_id, None).await?;
        if !matches!(
            old.status,
            AppointmentStatus::Booked | AppointmentStatus::Proposed
        ) {
            return Err(Error::invalid_transition(format!(
                "appointment {appointment_id} is {:?}; only a booked appointment can be moved",
                old.status
            )));
        }
        if old.slot_id == Some(new_slot_id) {
            return Err(Error::conflict(
                "that is the slot the appointment is already in",
            ));
        }
        SlotRepository::lock_for_move(
            txn,
            old.slot_id.unwrap_or(new_slot_id),
            Some(new_slot_id),
            None,
        )
        .await?;
        let slot = SlotRepository::select_for_update(txn, new_slot_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("slot {new_slot_id}")))?;
        if slot.status != SlotStatus::Free {
            return Err(Error::conflict(format!(
                "slot {new_slot_id} is no longer free"
            )));
        }
        let clashes = AppointmentRepository::find_overlapping_for_patient_excluding(
            txn,
            old.person_id,
            slot.start_datetime,
            slot.end_datetime,
            old.id,
        )
        .await?;
        if !clashes.is_empty() {
            return Err(Error::conflict(
                "patient already has an overlapping appointment",
            ));
        }
        txn.run(Stmt::text("SAVEPOINT rebook".to_string())).await?;
        match Self::release_and_book(txn, &old, new_slot_id, ctx).await {
            Ok(moved) => {
                txn.run(Stmt::text("RELEASE SAVEPOINT rebook".to_string()))
                    .await?;
                Ok(moved)
            }
            Err(refusal) => {
                txn.run(Stmt::text("ROLLBACK TO SAVEPOINT rebook".to_string()))
                    .await?;
                Err(refusal)
            }
        }
    }

    /// The writes of a move. Only [`Self::rebook_tx`] calls it, inside its savepoint.
    async fn release_and_book(
        txn: &crate::db::sql::Txn,
        old: &Appointment,
        new_slot_id: Uuid,
        ctx: &UserContext,
    ) -> Result<(Appointment, Appointment)> {
        let cancelled = Self::cancel_tx(
            txn,
            old.id,
            CancelDetails {
                cancelled_by: CancelledBy::Patient,
                barrier_code: None,
                legacy_reason: Some(CancellationReason::Rescheduled),
            },
            ctx,
        )
        .await?;
        let link = EntryLink::Moved(old);
        let booked = Self::book_inner(txn, new_slot_id, old.person_id, link, ctx).await?;
        // The system that booked it moves or cancels it by its own id, which now means the new one (FND-162).
        PlacerIdRepository::follow(txn, old.id, booked.id).await?;
        // The referral is not part of the appointment model, so it is carried over here (FR-214).
        txn.run(Stmt::new(
            "UPDATE appointments SET referral_id = \
             (SELECT referral_id FROM appointments WHERE id = $1) WHERE id = $2",
            [old.id.into(), booked.id.into()],
        ))
        .await?;
        Self::mark_referral_booked(txn, booked.id, ctx).await?;
        let booked = Self::keep_modality(txn, old, booked, ctx).await?;
        Ok((cancelled, booked))
    }

    /// A visit by phone or video stays one when it is moved, if a clinician has approved that for the service of the
    /// new slot (FR-66, FR-67). Otherwise it is in person again, which the patient may not be able to come to, so a
    /// person rings them.
    async fn keep_modality(
        txn: &crate::db::sql::Txn,
        old: &Appointment,
        mut booked: Appointment,
        ctx: &UserContext,
    ) -> Result<Appointment> {
        if old.modality == Modality::InPerson {
            return Ok(booked);
        }
        if !crate::virtual_visits::service_is_virtual_ok(txn, booked.slot_id).await? {
            crate::follow_up::ask_for_call(
                txn,
                booked.id,
                booked.person_id,
                CallReason::InPersonAgain,
                Timestamp::now(),
            )
            .await?;
            return Ok(booked);
        }
        booked.modality = old.modality;
        booked.conversion_state = old.conversion_state;
        booked.conversion_barrier_code = old.conversion_barrier_code;
        booked.converted_at = old.converted_at;
        let booked = AppointmentRepository::update(txn, &booked).await?;
        AuditLogRepository::log(
            txn,
            "appointment",
            booked.id,
            "modality_kept_on_move",
            None,
            Some(serde_json::json!({
                "modality": booked.modality.as_str(),
                "moved_from": old.id,
            })),
            ctx,
        )
        .await?;
        Ok(booked)
    }

    /// The referral an appointment was booked from is booked, whether it was booked from the referral itself or from
    /// its waiting-list entry. The appointment then names it.
    pub(crate) async fn mark_referral_booked(
        txn: &crate::db::sql::Txn,
        appointment_id: Uuid,
        ctx: &UserContext,
    ) -> Result<()> {
        let booked = txn
            .one(Stmt::new(
                "UPDATE referrals r SET status = 'booked', updated_at = now() \
                 FROM appointments a LEFT JOIN waitlist_entries w ON w.id = a.from_waitlist_entry_id \
                 WHERE a.id = $1 AND r.id = COALESCE(a.referral_id, w.referral_id) \
                   AND r.status IN ('received', 'waitlisted') RETURNING r.id",
                [appointment_id.into()],
            ))
            .await?;
        let Some(referral) = booked else {
            return Ok(());
        };
        let referral: Uuid = referral.col("id")?;
        txn.run(Stmt::new(
            "UPDATE appointments SET referral_id = $2 WHERE id = $1 AND referral_id IS NULL",
            [appointment_id.into(), referral.into()],
        ))
        .await?;
        Self::referral_changed(txn, referral, "booked", "booked", appointment_id, ctx).await
    }

    /// The appointment a referral was booked into is not going ahead, and it has no other: it waits again, on the
    /// waiting list when it has an entry there. Called before [`Self::sync_waitlist`], so that the referral is
    /// locked before its entry, as when a suspicion is recorded.
    pub(crate) async fn reopen_referral(
        txn: &crate::db::sql::Txn,
        appointment_id: Uuid,
        ctx: &UserContext,
    ) -> Result<()> {
        let reopened = txn
            .one(Stmt::new(
                "UPDATE referrals r SET updated_at = now(), status = CASE WHEN EXISTS \
                   (SELECT 1 FROM waitlist_entries w WHERE w.referral_id = r.id AND w.status IN ('waiting', 'booked')) \
                   THEN 'waitlisted' ELSE 'received' END \
                 FROM appointments a WHERE a.id = $1 AND r.id = a.referral_id AND r.status = 'booked' \
                   AND NOT EXISTS (SELECT 1 FROM appointments o WHERE o.referral_id = r.id AND o.id <> a.id \
                     AND o.deleted_at IS NULL AND o.status NOT IN ('cancelled', 'no_show')) \
                 RETURNING r.id, r.status",
                [appointment_id.into()],
            ))
            .await?;
        let Some(row) = reopened else {
            return Ok(());
        };
        let status: String = row.col("status")?;
        Self::referral_changed(
            txn,
            row.col("id")?,
            "reopened",
            &status,
            appointment_id,
            ctx,
        )
        .await
    }

    async fn referral_changed(
        txn: &crate::db::sql::Txn,
        referral: Uuid,
        action: &str,
        status: &str,
        appointment_id: Uuid,
        ctx: &UserContext,
    ) -> Result<()> {
        AuditLogRepository::log(
            txn,
            "referral",
            referral,
            action,
            None,
            Some(serde_json::json!({ "status": status, "appointment_id": appointment_id })),
            ctx,
        )
        .await
    }

    /// Keep the waiting-list entry an appointment came from in step with it (CORE-2). It moves an
    /// entry only when this appointment is responsible for the entry's current state, so a
    /// removed or already-treated entry is never disturbed. A miss or cancellation returns the
    /// patient to `waiting`; it never removes them (CAP-7).
    pub(crate) async fn sync_waitlist(
        txn: &crate::db::sql::Txn,
        appt: &Appointment,
        to: WaitlistStatus,
        ctx: &UserContext,
    ) -> Result<()> {
        let Some(entry_id) = appt.from_waitlist_entry_id else {
            return Ok(());
        };
        // Under its lock: the whole row is written back, so a removal at this moment would be undone (FND-172).
        let mut entry = match WaitlistRepository::lock_entry_if_current(txn, entry_id, None).await {
            Ok(entry) => entry,
            Err(Error::NotFound(_)) => return Ok(()),
            Err(e) => return Err(e),
        };
        let responsible = match to {
            WaitlistStatus::Booked => entry.status == WaitlistStatus::Waiting,
            WaitlistStatus::Waiting | WaitlistStatus::Treated => {
                entry.status == WaitlistStatus::Booked
            }
            WaitlistStatus::Removed => false,
        };
        if !responsible {
            return Ok(());
        }
        let from = entry.status;
        entry.status = to;
        entry.updated_at = jiff::Timestamp::now();
        let entry = WaitlistRepository::update_entry(txn, &entry).await?;
        AuditLogRepository::log(
            txn,
            "waitlist_entry",
            entry.id,
            "status_changed",
            Some(serde_json::json!({ "status": from })),
            Some(serde_json::json!({ "status": to, "appointment_id": appt.id })),
            ctx,
        )
        .await?;
        OutboxRepository::publish(
            txn,
            "WaitlistStatusChanged",
            &serde_json::json!({
                "entry_id": entry.id, "from": from, "to": to, "appointment_id": appt.id,
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn cancel(
        &self,
        appointment_id: Uuid,
        reason: CancellationReason,
        ctx: &UserContext,
    ) -> Result<Appointment> {
        self.cancel_with(
            appointment_id,
            CancelDetails {
                cancelled_by: CancelledBy::of(reason),
                barrier_code: None,
                legacy_reason: Some(reason),
            },
            ctx,
        )
        .await
    }

    /// Cancel and record who cancelled, the patient's barrier if they gave one, when, and how many
    /// whole days of notice the service had (CAP-1). The outbox event carries the same facts so a
    /// consumer can tell an early release from a late one without another query.
    pub async fn cancel_with(
        &self,
        appointment_id: Uuid,
        details: CancelDetails,
        ctx: &UserContext,
    ) -> Result<Appointment> {
        let ctx = ctx.clone();
        let appt = self
            .db
            .in_txn::<_, Appointment>(|txn| {
                Box::pin(async move { Self::cancel_tx(txn, appointment_id, details, &ctx).await })
            })
            .await?;
        self.publish_cancelled(&appt).await;
        Ok(appt)
    }

    /// [`Self::cancel_with`] that refuses, with `PreconditionFailed`, when the appointment has changed
    /// since the caller read it (OFH-1). `expected` is the `updated_at` the caller saw, compared to the
    /// microsecond (the precision the database keeps). `None` skips the comparison. The row is locked
    /// first, so two requests that read the same version cannot both pass: the second waits, then gets `412`.
    pub async fn cancel_if_unchanged(
        &self,
        appointment_id: Uuid,
        details: CancelDetails,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<Appointment> {
        let ctx = ctx.clone();
        let appt = self
            .db
            .in_txn::<_, Appointment>(|txn| {
                Box::pin(async move {
                    AppointmentRepository::lock_if_current(txn, appointment_id, expected).await?;
                    Self::cancel_tx(txn, appointment_id, details, &ctx).await
                })
            })
            .await?;
        self.publish_cancelled(&appt).await;
        Ok(appt)
    }

    /// Move an appointment to another free slot, atomically. See `Self::rebook_tx`.
    pub async fn rebook(
        &self,
        appointment_id: Uuid,
        new_slot_id: Uuid,
        ctx: &UserContext,
    ) -> Result<(Appointment, Appointment)> {
        let ctx = ctx.clone();
        let (old, new) = self
            .db
            .in_txn::<_, (Appointment, Appointment)>(|txn| {
                Box::pin(
                    async move { Self::rebook_tx(txn, appointment_id, new_slot_id, &ctx).await },
                )
            })
            .await?;
        self.publish_cancelled(&old).await;
        self.publish_booked(&new).await;
        Ok((old, new))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_maps_system_reasons_before_hitting_database() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = SchedulingService::new(
            pool,
            std::sync::Arc::new(crate::streaming::InMemoryEventPublisher::new()),
        );
        let err = svc
            .cancel(
                Uuid::new_v4(),
                CancellationReason::Other,
                &UserContext::system(),
            )
            .await
            .expect_err("closed pool");
        assert!(matches!(err, Error::Database(_)));
    }
}
