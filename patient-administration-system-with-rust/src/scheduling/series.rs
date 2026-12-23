//! Recurring appointment series service (v0.9.0).
//!
//! The orchestration around `appointment_series` rows + the N
//! `appointments` they expand into. The pure recurrence math lives in
//! [`crate::models::appointment_series::compute_occurrences`]; this
//! module bridges it to persistence + audit + outbox.
//!
//! Two transactional invariants:
//!
//! 1. **Create is atomic.** The series row, each occurrence row, the
//!    audit log entry, and the outbox event all commit together; any
//!    per-patient overlap rolls back the whole thing.
//! 2. **Cancel only touches visits still to come.** Each is cancelled as a single appointment is
//!    (`SchedulingService::cancel_tx`), so it has its notice, its audit row and its event, and its ride is
//!    cancelled. A visit that has started, or was attended, missed or cancelled, is left as it is.

use crate::db::sql::{Pool, Transact};
use std::sync::Arc;

use jiff::Timestamp;
use uuid::Uuid;

use super::{CancelDetails, SchedulingService};
use crate::db::repositories::{
    appointment::AppointmentRepository,
    appointment_series::AppointmentSeriesRepository,
    audit::{AuditLogRepository, UserContext},
    outbox::OutboxRepository,
};
use crate::error::LogErr;
use crate::models::appointment::{Appointment, AppointmentStatus, CancellationReason, CancelledBy};
use crate::models::appointment_series::{
    AppointmentSeries, RecurrenceRule, SeriesStatus, compute_occurrences,
};
use crate::streaming::{DomainEvent, EventPublisher};
use crate::{Error, Result};

/// Application service for recurring appointment series.
pub struct SeriesService {
    db: Pool,
    publisher: Arc<dyn EventPublisher>,
    /// Tells the others about each visit cancelled: the transport provider, and the standby list.
    scheduling: Arc<SchedulingService>,
}

/// Input payload for [`SeriesService::preview`] and
/// [`SeriesService::create`]. Same shape on the wire as the REST
/// request structs in `api::rest::handlers`.
#[derive(Debug, Clone)]
pub struct CreateSeriesInput {
    pub person_id: Uuid,
    pub worker_id: Option<Uuid>,
    pub service_type: String,
    pub start_datetime: Timestamp,
    pub duration_minutes: u32,
    pub rule: RecurrenceRule,
    pub reason: Option<String>,
}

/// Result of [`SeriesService::preview`] — the computed occurrence
/// datetimes without any DB writes. The UI calls this before the user
/// confirms `create`, so users can spot a clinic-closed Wednesday before
/// 26 weekly appointments hit the database.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PreviewResult {
    pub occurrences: Vec<Timestamp>,
    pub total: usize,
}

/// Result of [`SeriesService::create`] — the persisted series + its
/// concrete appointment rows.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct CreateSeriesResult {
    pub series: AppointmentSeries,
    pub appointments: Vec<Appointment>,
}

/// Result of [`SeriesService::get_with_occurrences`] and the cancel
/// endpoint. Shape mirrors `CreateSeriesResult`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct SeriesWithOccurrences {
    pub series: AppointmentSeries,
    pub appointments: Vec<Appointment>,
}

impl SeriesService {
    pub fn new(db: Pool, publisher: Arc<dyn EventPublisher>) -> Self {
        let scheduling = Arc::new(SchedulingService::new(db.clone(), publisher.clone()));
        Self::with_scheduling(db, publisher, scheduling)
    }

    /// With the scheduling service the rest of the application uses, which knows the transport service.
    pub fn with_scheduling(
        db: Pool,
        publisher: Arc<dyn EventPublisher>,
        scheduling: Arc<SchedulingService>,
    ) -> Self {
        Self {
            db,
            publisher,
            scheduling,
        }
    }

    /// Pure dry-run: compute the recurrence's concrete datetimes and
    /// hand them back. No DB hit. No overlap check — the UI is welcome
    /// to call `find_overlapping_for_patient` separately if it wants
    /// to surface conflicts in the preview, but the *contract* of
    /// preview is "this is what `create` would attempt to insert".
    pub fn preview(&self, input: &CreateSeriesInput) -> Result<PreviewResult> {
        let occurrences = compute_occurrences(
            &input.rule,
            input.start_datetime,
            &crate::inbound::messages::timezone()?,
        )?;
        let total = occurrences.len();
        Ok(PreviewResult { occurrences, total })
    }

    /// Persist a series + every occurrence in one DB transaction. Any
    /// per-patient overlap on any occurrence rolls back the whole
    /// transaction — the caller can re-run after resolving conflicts.
    ///
    /// On success: emits `AppointmentSeriesCreated` to the outbox and
    /// publishes a best-effort event to the in-process [`EventPublisher`].
    pub async fn create(
        &self,
        input: CreateSeriesInput,
        ctx: &UserContext,
    ) -> Result<CreateSeriesResult> {
        // Validate + expand up front so a bad rule fails before we open
        // the transaction. compute_occurrences re-validates internally,
        // but doing it twice is cheap and gives a cleaner error.
        input.rule.validate()?;
        let occurrences_at = compute_occurrences(
            &input.rule,
            input.start_datetime,
            &crate::inbound::messages::timezone()?,
        )?;
        if occurrences_at.is_empty() {
            return Err(Error::validation(
                "recurrence rule produced zero occurrences (until-before-start?)",
            ));
        }
        if input.duration_minutes == 0 {
            return Err(Error::validation("duration_minutes must be >= 1"));
        }

        let series = AppointmentSeries {
            id: Uuid::new_v4(),
            person_id: input.person_id,
            worker_id: input.worker_id,
            service_type: input.service_type.clone(),
            start_datetime: input.start_datetime,
            duration_minutes: input.duration_minutes,
            rule: input.rule.clone(),
            status: SeriesStatus::Active,
            reason: input.reason.clone(),
            created_at: jiff::Timestamp::now(),
            updated_at: jiff::Timestamp::now(),
        };

        let series_clone = series.clone();
        let ctx_clone = ctx.clone();
        let duration_minutes = input.duration_minutes;
        let res = self
            .db
            .in_txn::<_, CreateSeriesResult>(|txn| {
                Box::pin(async move {
                    AppointmentRepository::lock_patient(txn, series_clone.person_id).await?;
                    AppointmentSeriesRepository::create(txn, &series_clone).await?;
                    let mut appointments = Vec::with_capacity(occurrences_at.len());
                    for start in occurrences_at {
                        let end = crate::time::plus(
                            start,
                            jiff::SignedDuration::from_mins(i64::from(duration_minutes)),
                        )?;
                        // Atomic overlap reject: any conflict on any
                        // occurrence aborts the series. The diagnostic
                        // names the conflicting appointment + datetime
                        // so the user can fix it before the next try.
                        let conflicts = AppointmentRepository::find_overlapping_for_patient(
                            txn,
                            series_clone.person_id,
                            start,
                            end,
                        )
                        .await?;
                        if let Some(c) = conflicts.first() {
                            return Err(Error::conflict(format!(
                                "series occurrence at {start} overlaps existing \
                                 appointment {} ({}..{})",
                                c.id, c.start_datetime, c.end_datetime
                            )));
                        }
                        let mut a = Appointment::new(series_clone.person_id, start, end);
                        a.worker_id = series_clone.worker_id;
                        a.status = AppointmentStatus::Booked;
                        a.reason = series_clone.reason.clone();
                        a.series_id = Some(series_clone.id);
                        let saved = AppointmentRepository::create(txn, &a).await?;
                        let service = Some(series_clone.service_type.as_str());
                        crate::follow_up::set_service(txn, saved.id, service).await?;
                        crate::interpreter::on_booked(txn, &saved).await?;
                        appointments.push(saved);
                    }
                    AuditLogRepository::log(
                        txn,
                        "appointment_series",
                        series_clone.id,
                        "create",
                        None,
                        Some(serde_json::json!({
                            "series_id": series_clone.id,
                            "person_id": series_clone.person_id,
                            "count": appointments.len(),
                        })),
                        &ctx_clone,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "AppointmentSeriesCreated",
                        &serde_json::json!({
                            "series_id": series_clone.id,
                            "person_id": series_clone.person_id,
                            "count": appointments.len(),
                        }),
                    )
                    .await?;
                    Ok(CreateSeriesResult {
                        series: series_clone,
                        appointments,
                    })
                })
            })
            .await?;

        self.publisher
            .publish(DomainEvent::new(
                "AppointmentSeriesCreated",
                serde_json::json!({
                    "series_id": res.series.id,
                    "count": res.appointments.len(),
                }),
            ))
            .await
            .log_warn("in-process event");
        Ok(res)
    }

    /// Cancel the series and every visit still to come (`Proposed` or `Booked`, and not started), each through the
    /// ordinary cancellation. The rest are left alone. One transaction: all of it, or none.
    pub async fn cancel(
        &self,
        series_id: Uuid,
        reason: CancellationReason,
        ctx: &UserContext,
    ) -> Result<SeriesWithOccurrences> {
        let ctx_clone = ctx.clone();
        let (res, cancelled) = self
            .db
            .in_txn::<_, (SeriesWithOccurrences, Vec<Uuid>)>(|txn| {
                Box::pin(async move {
                    let series = AppointmentSeriesRepository::find_by_id(txn, series_id)
                        .await?
                        .ok_or_else(|| {
                            Error::not_found(format!("appointment_series {series_id}"))
                        })?;
                    let occurrences =
                        AppointmentSeriesRepository::list_occurrences(txn, series_id).await?;
                    let now = Timestamp::now();
                    let mut updated_occurrences = Vec::with_capacity(occurrences.len());
                    let mut cancelled = Vec::new();
                    for occ in occurrences {
                        // Lock the occurrence and decide from its state now, not from the list read above:
                        // someone may have checked the patient in (or cancelled it) since (OFH-11).
                        let occ = AppointmentRepository::lock_if_current(txn, occ.id, None).await?;
                        let open = matches!(
                            occ.status,
                            AppointmentStatus::Proposed | AppointmentStatus::Booked
                        );
                        if !open || occ.start_datetime <= now {
                            updated_occurrences.push(occ);
                            continue;
                        }
                        let details = CancelDetails {
                            cancelled_by: CancelledBy::of(reason),
                            barrier_code: None,
                            legacy_reason: Some(reason),
                        };
                        let occ =
                            SchedulingService::cancel_tx(txn, occ.id, details, &ctx_clone).await?;
                        cancelled.push(occ.id);
                        updated_occurrences.push(occ);
                    }
                    let series_after =
                        AppointmentSeriesRepository::mark_cancelled(txn, series_id).await?;
                    AuditLogRepository::log(
                        txn,
                        "appointment_series",
                        series_id,
                        "cancel",
                        None,
                        Some(serde_json::json!({
                            "series_id": series_id,
                            "cancelled_occurrences": cancelled.len(),
                        })),
                        &ctx_clone,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "AppointmentSeriesCancelled",
                        &serde_json::json!({
                            "series_id": series_id,
                            "person_id": series.person_id,
                            "cancelled_occurrences": cancelled.len(),
                        }),
                    )
                    .await?;
                    let res = SeriesWithOccurrences {
                        series: series_after,
                        appointments: updated_occurrences,
                    };
                    Ok((res, cancelled))
                })
            })
            .await?;

        for appt in &res.appointments {
            if cancelled.contains(&appt.id) {
                self.scheduling.publish_cancelled(appt).await;
            }
        }

        self.publisher
            .publish(DomainEvent::new(
                "AppointmentSeriesCancelled",
                serde_json::json!({ "series_id": series_id }),
            ))
            .await
            .log_warn("in-process event");
        Ok(res)
    }

    /// Read the series row + every linked occurrence (any status).
    pub async fn get_with_occurrences(
        &self,
        series_id: Uuid,
    ) -> Result<Option<SeriesWithOccurrences>> {
        let series = AppointmentSeriesRepository::find_by_id(&self.db, series_id).await?;
        let Some(series) = series else {
            return Ok(None);
        };
        let appointments =
            AppointmentSeriesRepository::list_occurrences(&self.db, series_id).await?;
        Ok(Some(SeriesWithOccurrences {
            series,
            appointments,
        }))
    }

    /// List every series belonging to a patient, newest-first.
    pub async fn list_by_patient(&self, person_id: Uuid) -> Result<Vec<AppointmentSeries>> {
        AppointmentSeriesRepository::list_by_patient(&self.db, person_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::appointment_series::{Frequency, RecurrenceEnd};

    #[test]
    fn test_preview_input_struct_constructs() {
        // Smoke test the input struct — real exercise lives in the
        // integration test where a DB is available.
        let _ = CreateSeriesInput {
            person_id: Uuid::new_v4(),
            worker_id: None,
            service_type: "cardiology".into(),
            start_datetime: jiff::Timestamp::now(),
            duration_minutes: 30,
            rule: RecurrenceRule {
                frequency: Frequency::Weekly,
                interval: 1,
                by_weekday: None,
                end: RecurrenceEnd::Count { count: 4 },
            },
            reason: None,
        };
    }

    #[tokio::test]
    async fn preview_and_create_validate_occurrences_and_duration_without_db() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = SeriesService::new(
            pool,
            Arc::new(crate::streaming::InMemoryEventPublisher::new()),
        );
        let start = crate::time::utc(2026, 6, 1, 9, 0, 0);
        let mut input = CreateSeriesInput {
            person_id: Uuid::new_v4(),
            worker_id: None,
            service_type: "cardiology".into(),
            start_datetime: start,
            duration_minutes: 30,
            rule: RecurrenceRule {
                frequency: Frequency::Weekly,
                interval: 1,
                by_weekday: None,
                end: RecurrenceEnd::Count { count: 3 },
            },
            reason: None,
        };
        let preview = svc.preview(&input).expect("preview");
        assert_eq!(preview.total, 3);
        assert_eq!(preview.occurrences.len(), 3);

        // Zero duration rejected before DB.
        input.duration_minutes = 0;
        assert!(
            svc.create(input.clone(), &UserContext::system())
                .await
                .is_err()
        );

        // `until` before `start` yields zero occurrences -> rejected before DB.
        input.duration_minutes = 30;
        input.rule.end = RecurrenceEnd::Until {
            until: crate::time::utc(2026, 5, 1, 9, 0, 0),
        };
        assert!(svc.create(input, &UserContext::system()).await.is_err());
    }
}
