//! appointment repository

use crate::db::sql::{Conn, Stmt, Table};
use jiff::Timestamp;
use uuid::Uuid;

use crate::db::entities::appointment;
use crate::models::appointment::{
    Appointment, AppointmentStatus, CancellationReason, classify_release,
};
use crate::{Error, Result};

pub struct AppointmentRepository;

/// Which of a patient's appointments a page lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatientWindow {
    All,
    Upcoming,
    Past,
}

impl PatientWindow {
    /// `upcoming`, `past` or nothing (all).
    pub fn parse(s: Option<&str>) -> Result<Self> {
        match s.map(str::trim) {
            None | Some("") => Ok(Self::All),
            Some("upcoming") => Ok(Self::Upcoming),
            Some("past") => Ok(Self::Past),
            Some(other) => Err(Error::validation(format!(
                "when must be upcoming or past, not {other:?}"
            ))),
        }
    }
}

impl AppointmentRepository {
    pub async fn create<C: Conn>(conn: &C, a: &Appointment) -> Result<Appointment> {
        let am = to_row(a);
        // Return the stored row, so derived fields (`release_class`) are always computed.
        let stored = am.insert(conn).await?;
        from_model(stored)
    }

    pub async fn find_by_id<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Appointment>> {
        let m = conn
            .one_as::<appointment::Model>(Stmt::new(
                "SELECT * FROM appointments WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        m.map(from_model).transpose()
    }

    /// Lock the appointment's row for the rest of the transaction and check it is the version the caller read
    /// (OFH-1). `expected` is the `updated_at` the caller saw; `None` (the caller sent `*`) skips the
    /// comparison but still takes the lock. Compared to the microsecond, the precision the database keeps.
    /// With the lock held a second writer waits, then sees the new `updated_at` and gets `412`.
    pub async fn lock_if_current<C: Conn>(
        conn: &C,
        id: Uuid,
        expected: Option<jiff::Timestamp>,
    ) -> Result<Appointment> {
        let m = conn
            .one_as::<appointment::Model>(Stmt::new(
                "SELECT * FROM appointments WHERE id = $1 LIMIT 1 FOR UPDATE",
                [id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("appointment {id}")))?;
        let appt = from_model(m)?;
        if !crate::api::rest::concurrency::is_current(appt.updated_at, expected) {
            return Err(Error::precondition_failed(
                "the appointment has changed since it was read; read it again",
            ));
        }
        Ok(appt)
    }

    pub async fn update<C: Conn>(conn: &C, a: &Appointment) -> Result<Appointment> {
        let stored = to_row(a).update_row(conn).await?;
        from_model(stored)
    }

    pub async fn list_by_patient<C: Conn>(conn: &C, person_id: Uuid) -> Result<Vec<Appointment>> {
        let rows = conn
            .all_as::<appointment::Model>(Stmt::new(
                "SELECT * FROM appointments WHERE person_id = $1 AND deleted_at IS NULL",
                [person_id.into()],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }

    /// One page of a patient's appointments (audit PA-14). `Upcoming` are those not yet started, soonest first;
    /// `Past` the rest, most recent first; `All` every one, earliest first. Ties go by id, so pages are stable.
    pub async fn list_for_patient<C: Conn>(
        conn: &C,
        person_id: Uuid,
        when: PatientWindow,
        now: Timestamp,
        rows: crate::paging::Rows,
    ) -> Result<Vec<Appointment>> {
        let (filter, order) = match when {
            PatientWindow::All => ("", "start_datetime, id"),
            PatientWindow::Upcoming => (" AND start_datetime >= $2", "start_datetime, id"),
            PatientWindow::Past => (" AND start_datetime < $2", "start_datetime DESC, id DESC"),
        };
        let rows = conn
            .all_as::<appointment::Model>(Stmt::new(
                format!(
                    "SELECT * FROM appointments WHERE person_id = $1 AND deleted_at IS NULL{filter} \
                     ORDER BY {order} LIMIT $3 OFFSET $4"
                ),
                [person_id.into(), now.into(), rows.fetch()?.into(), rows.offset()?.into()],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Appointments changed in `[since, before)` (TSC-6), deleted ones too (their `deleted_at` says so), oldest
    /// change first, ties by id; within `[from, to)` of their start when a window is given.
    #[allow(
        clippy::too_many_arguments,
        reason = "the two windows of one query and its page"
    )]
    pub async fn list_changed<C: Conn>(
        conn: &C,
        window: crate::paging::Window,
        from: Option<Timestamp>,
        to: Option<Timestamp>,
        rows: crate::paging::Rows,
    ) -> Result<Vec<Appointment>> {
        let rows = conn
            .all_as::<appointment::Model>(Stmt::new(
                "SELECT * FROM appointments WHERE updated_at >= $1 AND ($7::uuid IS NULL OR (updated_at, id) > ($1, $7)) AND ($2::timestamptz IS NULL OR updated_at < $2) \
                 AND ($3::timestamptz IS NULL OR start_datetime >= $3) AND ($4::timestamptz IS NULL OR start_datetime < $4) \
                 ORDER BY updated_at, id LIMIT $5 OFFSET $6",
                [
                    window.since.into(),
                    window.before.into(),
                    from.into(),
                    to.into(),
                    rows.fetch()?.into(),
                    rows.offset()?.into(), window.after.into(),
                ],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }

    /// All non-deleted appointments (any status) starting inside `[from, to)`,
    /// earliest first; backs the staff calendar.
    pub async fn list_between<C: Conn>(
        conn: &C,
        from: jiff::Timestamp,
        to: jiff::Timestamp,
        rows: crate::paging::Rows,
    ) -> Result<Vec<Appointment>> {
        let rows = conn.all_as::<appointment::Model>(Stmt::new("SELECT * FROM appointments WHERE start_datetime >= $1 AND start_datetime < $2 AND deleted_at IS NULL ORDER BY start_datetime, id LIMIT $3 OFFSET $4", [from.into(), to.into(), rows.fetch()?.into(), rows.offset()?.into()])).await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Booked appointments whose start falls inside `[from, to)`; the
    /// reminder scheduler's work list.
    pub async fn list_booked_starting_between<C: Conn>(
        conn: &C,
        from: jiff::Timestamp,
        to: jiff::Timestamp,
    ) -> Result<Vec<Appointment>> {
        let rows = conn.all_as::<appointment::Model>(Stmt::new("SELECT * FROM appointments WHERE status = $1 AND start_datetime >= $2 AND start_datetime < $3 AND deleted_at IS NULL", [appointment_status_to_str(AppointmentStatus::Booked).into(), from.into(), to.into()])).await?;
        rows.into_iter().map(from_model).collect()
    }

    /// When appointment `id` was last moved in place (FR-265), if it was.
    pub async fn moved_at<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Timestamp>> {
        Ok(conn
            .one(Stmt::new(
                "SELECT moved_at FROM appointments WHERE id = $1",
                [id.into()],
            ))
            .await?
            .map(|r| crate::db::row::RowExt::col::<Option<Timestamp>>(&r, "moved_at"))
            .transpose()?
            .flatten())
    }

    /// Booked appointments still to come that were moved in place and whose patient has not been told: no letter of
    /// template `name` since the move. The one moved longest ago first.
    pub async fn list_moved_untold<C: Conn>(
        conn: &C,
        name: &str,
        now: Timestamp,
    ) -> Result<Vec<Appointment>> {
        let rows = conn
            .all_as::<appointment::Model>(Stmt::new(
                "SELECT a.* FROM appointments a WHERE a.moved_at IS NOT NULL AND a.status = $1 \
                   AND a.start_datetime > $2 AND a.deleted_at IS NULL \
                   AND NOT EXISTS (SELECT 1 FROM generated_letters l JOIN letter_templates t ON t.id = l.template_id \
                     WHERE l.appointment_id = a.id AND t.name = $3 AND l.status <> 'failed' AND l.created_at >= a.moved_at) \
                 ORDER BY a.moved_at, a.id",
                [
                    appointment_status_to_str(AppointmentStatus::Booked).into(),
                    now.into(),
                    name.into(),
                ],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Whether appointment `id` is still booked to start at `start`: the check a scheduled message makes at the
    /// moment it would go, so a cancellation or a move after the scan is not reminded (TSC-2).
    pub async fn still_booked_at<C: Conn>(conn: &C, id: Uuid, start: Timestamp) -> Result<bool> {
        Ok(conn
            .one(Stmt::new(
                "SELECT 1 AS ok FROM appointments WHERE id = $1 AND status = $2 AND start_datetime = $3 \
                 AND deleted_at IS NULL",
                [
                    id.into(),
                    appointment_status_to_str(AppointmentStatus::Booked).into(),
                    start.into(),
                ],
            ))
            .await?
            .is_some())
    }

    /// Appointments for a practitioner inside `[start, end)`.
    pub async fn list_by_practitioner<C: Conn>(
        conn: &C,
        worker_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<Vec<Appointment>> {
        let rows = conn.all_as::<appointment::Model>(Stmt::new("SELECT * FROM appointments WHERE worker_id = $1 AND deleted_at IS NULL AND start_datetime >= $2 AND start_datetime < $3", [worker_id.into(), start.into(), end.into()])).await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Appointments that overlap `[start, end)` for the given patient,
    /// Every appointment that belongs to a given recurring series, ordered
    /// by scheduled start. Soft-deleted rows are excluded.
    pub async fn list_by_series<C: Conn>(conn: &C, series_id: Uuid) -> Result<Vec<Appointment>> {
        let rows = conn.all_as::<appointment::Model>(Stmt::new("SELECT * FROM appointments WHERE series_id = $1 AND deleted_at IS NULL ORDER BY start_datetime", [series_id.into()])).await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Update one appointment row's status + cancellation_reason. Used by
    /// `SeriesService::cancel_series` to flip all future occurrences to
    /// `Cancelled` in one transaction. Idempotent: missing id → `Ok(None)`.
    pub async fn set_status_and_reason<C: Conn>(
        conn: &C,
        id: Uuid,
        new_status: AppointmentStatus,
        cancellation_reason: Option<CancellationReason>,
    ) -> Result<Option<Appointment>> {
        let m = match conn
            .one_as::<appointment::Model>(Stmt::new(
                "SELECT * FROM appointments WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?
        {
            Some(m) => m,
            None => return Ok(None),
        };
        let now = jiff::Timestamp::now();
        let mut am = m.patch();
        am.set("status", appointment_status_to_str(new_status).to_string());
        if let Some(reason) = cancellation_reason {
            am.set(
                "cancellation_reason",
                Some(cancellation_reason_to_str(reason).to_string()),
            );
        }
        am.set("updated_at", now);
        let updated = am.update(conn).await?;
        Ok(Some(from_model(updated)?))
    }

    /// Hold the patient's appointment times until the transaction ends (AUD-4). Every writer that checks for
    /// an overlap and then writes takes this **first**, before any slot or owner lock, so two writers for one
    /// patient run one after the other and cannot deadlock on each other. Taking it again is harmless.
    pub async fn lock_patient<C: Conn>(conn: &C, person_id: Uuid) -> Result<()> {
        conn.run(Stmt::new(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
            [format!("patient:{person_id}").into()],
        ))
        .await?;
        Ok(())
    }

    /// excluding terminal-cancelled/no-show statuses. Used to block
    /// double-booking, by a writer that holds [`Self::lock_patient`].
    pub async fn find_overlapping_for_patient<C: Conn>(
        conn: &C,
        person_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<Vec<Appointment>> {
        // Overlap: existing.start < new.end AND existing.end > new.start
        let rows = conn
            .all_as::<appointment::Model>(Stmt::new(
                "SELECT * FROM appointments WHERE person_id = $1 AND deleted_at IS NULL \
                 AND start_datetime < $2 AND end_datetime > $3 \
                 AND status NOT IN ('cancelled', 'no_show')",
                [person_id.into(), end.into(), start.into()],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Same as [`Self::find_overlapping_for_patient`] but excludes the row with
    /// `exclude_id`. Used by the SIU^S13 reschedule path (v0.17) to check
    /// whether the *new* time window collides with any *other* appointment
    /// for the patient — the reschedule itself naturally overlaps the row
    /// being rescheduled, and that's not a conflict.
    pub async fn find_overlapping_for_patient_excluding<C: Conn>(
        conn: &C,
        person_id: Uuid,
        start: Timestamp,
        end: Timestamp,
        exclude_id: Uuid,
    ) -> Result<Vec<Appointment>> {
        let rows = conn
            .all_as::<appointment::Model>(Stmt::new(
                "SELECT * FROM appointments WHERE person_id = $1 AND id <> $2 AND deleted_at IS NULL \
                 AND start_datetime < $3 AND end_datetime > $4 \
                 AND status NOT IN ('cancelled', 'no_show')",
                [person_id.into(), exclude_id.into(), end.into(), start.into()],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }
}

// --- conversion helpers ---

pub(crate) fn appointment_status_to_str(s: AppointmentStatus) -> &'static str {
    s.as_str()
}

/// A stored status the code does not know is the server's fault, not the caller's.
pub(crate) fn appointment_status_from_str(s: &str) -> Result<AppointmentStatus> {
    s.parse()
        .map_err(|_| Error::internal(format!("unknown appointment status: {s}")))
}

pub(crate) fn cancellation_reason_to_str(c: CancellationReason) -> &'static str {
    match c {
        CancellationReason::PatientRequest => "patient_request",
        CancellationReason::ProviderRequest => "provider_request",
        CancellationReason::NoShow => "no_show",
        CancellationReason::Rescheduled => "rescheduled",
        CancellationReason::Other => "other",
    }
}

pub(crate) fn cancellation_reason_from_str(s: &str) -> Result<CancellationReason> {
    match s {
        "patient_request" => Ok(CancellationReason::PatientRequest),
        "provider_request" => Ok(CancellationReason::ProviderRequest),
        "no_show" => Ok(CancellationReason::NoShow),
        "rescheduled" => Ok(CancellationReason::Rescheduled),
        "other" => Ok(CancellationReason::Other),
        other => Err(Error::internal(format!(
            "unknown cancellation reason: {other}"
        ))),
    }
}

/// The snake_case wire name of a unit-variant enum, as stored in a text column.
fn enum_str<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|j| j.as_str().map(String::from))
        // RCA-DECL-1: only called on unit-variant enums, which always serialise to a string.
        .unwrap_or(String::new())
}

fn from_enum_str<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(s.to_string()))
        .map_err(|_| Error::internal(format!("unknown stored value: {s}")))
}

/// One page of appointments for a bulk export (OEMR-7): changed by `until` and, when `since` is given, after it;
/// not deleted; after `after` in id order, so a page never repeats or skips a row.
pub async fn list_for_export<C: Conn>(
    conn: &C,
    since: Option<Timestamp>,
    until: Timestamp,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Appointment>> {
    let rows = conn
        .all_as::<appointment::Model>(Stmt::new(
            "SELECT * FROM appointments WHERE deleted_at IS NULL AND updated_at <= $1 \
               AND ($2::timestamptz IS NULL OR updated_at > $2) AND ($3::uuid IS NULL OR id > $3) \
             ORDER BY id LIMIT $4",
            [until.into(), since.into(), after.into(), limit.into()],
        ))
        .await?;
    rows.into_iter().map(from_model).collect()
}

fn to_row(a: &Appointment) -> appointment::Model {
    appointment::Model {
        id: a.id,
        person_id: a.person_id,
        slot_id: a.slot_id,
        worker_id: a.worker_id,
        start_datetime: a.start_datetime,
        end_datetime: a.end_datetime,
        status: appointment_status_to_str(a.status).to_string(),
        reason: a.reason.clone(),
        from_waitlist_entry_id: a.from_waitlist_entry_id,
        cancellation_reason: a
            .cancellation_reason
            .map(|c| cancellation_reason_to_str(c).to_string()),
        series_id: a.series_id,
        cancelled_at: a.cancelled_at,
        cancelled_by: a.cancelled_by.map(|c| enum_str(&c)),
        barrier_code: a.barrier_code.map(|b| enum_str(&b)),
        notice_days: a.notice_days,
        confirmed_at: a.confirmed_at,
        modality: enum_str(&a.modality),
        conversion_state: a.conversion_state.map(|c| enum_str(&c)),
        conversion_barrier_code: a.conversion_barrier_code.map(|b| enum_str(&b)),
        converted_at: a.converted_at,
        arrived_at: a.arrived_at,
        completed_at: a.completed_at,
        current_room: a.current_room.clone(),
        deleted_at: a.deleted_at,
        created_at: a.created_at,
        updated_at: a.updated_at,
    }
}

fn from_model(m: appointment::Model) -> Result<Appointment> {
    Ok(Appointment {
        id: m.id,
        person_id: m.person_id,
        slot_id: m.slot_id,
        worker_id: m.worker_id,
        start_datetime: m.start_datetime,
        end_datetime: m.end_datetime,
        status: appointment_status_from_str(&m.status)?,
        reason: m.reason,
        from_waitlist_entry_id: m.from_waitlist_entry_id,
        cancellation_reason: m
            .cancellation_reason
            .as_deref()
            .map(cancellation_reason_from_str)
            .transpose()?,
        series_id: m.series_id,
        cancelled_at: m.cancelled_at,
        cancelled_by: m.cancelled_by.as_deref().map(from_enum_str).transpose()?,
        barrier_code: m.barrier_code.as_deref().map(from_enum_str).transpose()?,
        notice_days: m.notice_days,
        confirmed_at: m.confirmed_at,
        modality: from_enum_str(&m.modality)?,
        conversion_state: m
            .conversion_state
            .as_deref()
            .map(from_enum_str)
            .transpose()?,
        conversion_barrier_code: m
            .conversion_barrier_code
            .as_deref()
            .map(from_enum_str)
            .transpose()?,
        converted_at: m.converted_at,
        arrived_at: m.arrived_at,
        completed_at: m.completed_at,
        current_room: m.current_room,
        // Derived on read, never stored, so it cannot disagree with status and notice.
        release_class: classify_release(appointment_status_from_str(&m.status)?, m.notice_days),
        deleted_at: m.deleted_at,
        created_at: m.created_at,
        updated_at: m.updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_appointment_roundtrip_via_row() {
        let start = crate::time::utc(2026, 5, 20, 9, 0, 0);
        let end = crate::time::utc(2026, 5, 20, 10, 0, 0);
        let mut a = Appointment::new(Uuid::new_v4(), start, end);
        a.cancellation_reason = Some(CancellationReason::PatientRequest);
        let am = to_row(&a);
        let m = appointment::Model {
            id: am.id,
            person_id: am.person_id,
            slot_id: am.slot_id,
            worker_id: am.worker_id,
            start_datetime: am.start_datetime,
            end_datetime: am.end_datetime,
            status: am.status.clone(),
            reason: am.reason.clone(),
            from_waitlist_entry_id: am.from_waitlist_entry_id,
            cancellation_reason: am.cancellation_reason.clone(),
            series_id: am.series_id,
            cancelled_at: am.cancelled_at,
            cancelled_by: am.cancelled_by.clone(),
            barrier_code: am.barrier_code.clone(),
            notice_days: am.notice_days,
            confirmed_at: am.confirmed_at,
            modality: am.modality.clone(),
            conversion_state: am.conversion_state.clone(),
            conversion_barrier_code: am.conversion_barrier_code.clone(),
            converted_at: am.converted_at,
            arrived_at: am.arrived_at,
            completed_at: am.completed_at,
            current_room: am.current_room.clone(),
            deleted_at: am.deleted_at,
            created_at: am.created_at,
            updated_at: am.updated_at,
        };
        let back = from_model(m).expect("from_model");
        assert_eq!(back.id, a.id);
        assert_eq!(back.status, AppointmentStatus::Proposed);
        assert_eq!(
            back.cancellation_reason,
            Some(CancellationReason::PatientRequest)
        );
    }

    #[test]
    fn test_outcome_fields_roundtrip_and_release_class_is_derived() {
        use crate::models::appointment::{BarrierCode, CancelledBy, ReleaseClass};
        let start = crate::time::utc(2026, 5, 20, 9, 0, 0);
        let mut a = Appointment::new(
            Uuid::new_v4(),
            start,
            start + jiff::SignedDuration::from_hours(1),
        );
        a.status = AppointmentStatus::Cancelled;
        a.cancelled_at = Some(start - crate::time::days(5));
        a.cancelled_by = Some(CancelledBy::Patient);
        a.barrier_code = Some(BarrierCode::CannotTravel);
        a.notice_days = Some(5);
        let am = to_row(&a);
        assert_eq!(am.barrier_code.clone().as_deref(), Some("cannot_travel"));
        assert_eq!(am.cancelled_by.clone().as_deref(), Some("patient"));
        let m = appointment::Model {
            id: a.id,
            person_id: a.person_id,
            slot_id: None,
            worker_id: None,
            start_datetime: am.start_datetime,
            end_datetime: am.end_datetime,
            status: "cancelled".into(),
            reason: None,
            from_waitlist_entry_id: None,
            cancellation_reason: None,
            series_id: None,
            cancelled_at: am.cancelled_at,
            cancelled_by: Some("patient".into()),
            barrier_code: Some("cannot_travel".into()),
            notice_days: Some(5),
            confirmed_at: None,
            modality: "in_person".into(),
            conversion_state: None,
            conversion_barrier_code: None,
            converted_at: None,
            arrived_at: None,
            completed_at: None,
            current_room: None,
            deleted_at: None,
            created_at: am.created_at,
            updated_at: am.updated_at,
        };
        let back = from_model(m).unwrap();
        assert_eq!(back.barrier_code, Some(BarrierCode::CannotTravel));
        assert_eq!(back.cancelled_by, Some(CancelledBy::Patient));
        assert_eq!(back.notice_days, Some(5));
        assert_eq!(back.release_class, Some(ReleaseClass::EarlyRelease));
    }

    #[test]
    fn every_cancellation_reason_round_trips_through_its_text_and_unknown_text_is_refused() {
        for c in [
            CancellationReason::PatientRequest,
            CancellationReason::ProviderRequest,
            CancellationReason::NoShow,
            CancellationReason::Rescheduled,
            CancellationReason::Other,
        ] {
            assert_eq!(
                cancellation_reason_from_str(cancellation_reason_to_str(c)).unwrap(),
                c
            );
        }
        assert!(cancellation_reason_from_str("weather").is_err());
        assert!(appointment_status_from_str("levitating").is_err());
        assert!(from_enum_str::<crate::models::appointment::BarrierCode>("bogus_barrier").is_err());
    }

    #[tokio::test]
    async fn list_by_practitioner_surfaces_closed_pool_error() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let now = jiff::Timestamp::now();
        let err = AppointmentRepository::list_by_practitioner(&pool, Uuid::new_v4(), now, now)
            .await
            .expect_err("closed pool");
        assert!(matches!(err, crate::Error::Database(_)));
    }
}
