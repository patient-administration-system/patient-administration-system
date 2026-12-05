//! appointment_series repository (v0.9.0).
//!
//! Persists [`AppointmentSeries`] aggregates. The individual occurrence
//! rows live in `appointments` and are managed by
//! [`AppointmentRepository`] — this repo only owns the series record
//! itself.

use crate::db::sql::{Conn, Stmt, Table};
use uuid::Uuid;

use crate::db::entities::appointment_series;
use crate::db::repositories::appointment::AppointmentRepository;
use crate::models::appointment_series::{AppointmentSeries, SeriesStatus};
use crate::{Error, Result};

pub struct AppointmentSeriesRepository;

impl AppointmentSeriesRepository {
    /// Insert a new series row. The N occurrence rows are inserted
    /// separately by the caller (typically inside the same DB
    /// transaction) via [`AppointmentRepository::create`].
    pub async fn create<C: Conn>(conn: &C, s: &AppointmentSeries) -> Result<AppointmentSeries> {
        let am = to_row(s)?;
        am.insert(conn).await?;
        Ok(s.clone())
    }

    pub async fn find_by_id<C: Conn>(conn: &C, id: Uuid) -> Result<Option<AppointmentSeries>> {
        let m = conn
            .one_as::<appointment_series::Model>(Stmt::new(
                "SELECT * FROM appointment_series WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        m.map(from_model).transpose()
    }

    /// Every series row owned by a patient, newest-first.
    pub async fn list_by_patient<C: Conn>(
        conn: &C,
        person_id: Uuid,
    ) -> Result<Vec<AppointmentSeries>> {
        let rows = conn
            .all_as::<appointment_series::Model>(Stmt::new(
                "SELECT * FROM appointment_series WHERE person_id = $1 ORDER BY created_at DESC",
                [person_id.into()],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Flip the series row's status to `Cancelled` and stamp `updated_at`.
    /// Does **not** touch the contained appointment rows; callers cancel
    /// those separately so the audit trail records each one.
    pub async fn mark_cancelled<C: Conn>(conn: &C, id: Uuid) -> Result<AppointmentSeries> {
        let m = conn
            .one_as::<appointment_series::Model>(Stmt::new(
                "SELECT * FROM appointment_series WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("appointment_series {id}")))?;
        let now = jiff::Timestamp::now();
        let mut am = m.patch();
        am.set(
            "status",
            series_status_to_str(SeriesStatus::Cancelled).to_string(),
        );
        am.set("updated_at", now);
        let updated = am.update(conn).await?;
        from_model(updated)
    }

    /// Delegate to [`AppointmentRepository::list_by_series`] — convenience
    /// on the series repo so callers don't have to remember which side
    /// the join lives on.
    pub async fn list_occurrences<C: Conn>(
        conn: &C,
        series_id: Uuid,
    ) -> Result<Vec<crate::models::appointment::Appointment>> {
        AppointmentRepository::list_by_series(conn, series_id).await
    }
}

// --- conversions ---

fn series_status_to_str(s: SeriesStatus) -> &'static str {
    match s {
        SeriesStatus::Active => "active",
        SeriesStatus::Cancelled => "cancelled",
    }
}

fn series_status_from_str(s: &str) -> Result<SeriesStatus> {
    match s {
        "active" => Ok(SeriesStatus::Active),
        "cancelled" => Ok(SeriesStatus::Cancelled),
        other => Err(Error::internal(format!("unknown series status: {other}"))),
    }
}

fn to_row(s: &AppointmentSeries) -> Result<appointment_series::Model> {
    Ok(appointment_series::Model {
        id: s.id,
        person_id: s.person_id,
        worker_id: s.worker_id,
        service_type: s.service_type.clone(),
        start_datetime: s.start_datetime,
        duration_minutes: i32::try_from(s.duration_minutes)
            .map_err(|_| Error::validation("duration_minutes is too large"))?,
        rule: serde_json::to_value(&s.rule)
            .map_err(|e| Error::internal(format!("serialize rule: {e}")))?,
        status: series_status_to_str(s.status).to_string(),
        reason: s.reason.clone(),
        created_at: s.created_at,
        updated_at: s.updated_at,
    })
}

fn from_model(m: appointment_series::Model) -> Result<AppointmentSeries> {
    Ok(AppointmentSeries {
        id: m.id,
        person_id: m.person_id,
        worker_id: m.worker_id,
        service_type: m.service_type,
        start_datetime: m.start_datetime,
        // A stored duration below zero is corrupt data: an error, not zero (RCA-IN-6).
        duration_minutes: u32::try_from(m.duration_minutes)
            .map_err(|_| Error::internal("a stored series duration is negative"))?,
        rule: serde_json::from_value(m.rule)
            .map_err(|e| Error::internal(format!("deserialize rule: {e}")))?,
        status: series_status_from_str(&m.status)?,
        reason: m.reason,
        created_at: m.created_at,
        updated_at: m.updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::appointment_series::{Frequency, RecurrenceEnd, RecurrenceRule};

    #[test]
    fn test_series_status_roundtrip() {
        for s in [SeriesStatus::Active, SeriesStatus::Cancelled] {
            assert_eq!(series_status_from_str(series_status_to_str(s)).unwrap(), s);
        }
    }

    #[test]
    fn test_to_active_model_serialises_rule_to_json() {
        let s = AppointmentSeries::new(
            Uuid::new_v4(),
            "cardiology",
            jiff::Timestamp::now(),
            30,
            RecurrenceRule {
                frequency: Frequency::Weekly,
                interval: 1,
                by_weekday: None,
                end: RecurrenceEnd::Count { count: 4 },
            },
        );
        let am = to_row(&s).expect("to am");
        let rule_json = am.rule.clone();
        // The JSON blob contains the FREQ marker so a quick eyeball
        // assertion catches accidental schema drift.
        assert!(
            rule_json.to_string().contains("weekly"),
            "rule json should carry frequency: {rule_json}"
        );

        assert!(series_status_from_str("bogus").is_err());
        let mut too_long = s.clone();
        too_long.duration_minutes = u32::MAX;
        assert!(to_row(&too_long).is_err());

        let mut neg = am.clone();
        neg.duration_minutes = -5;
        assert!(from_model(neg).is_err());

        let mut bad_rule = am;
        bad_rule.rule = serde_json::json!("not-a-rule");
        assert!(from_model(bad_rule).is_err());
    }
}
