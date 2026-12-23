//! Activity and performance reporting (CORE-7).
//!
//! An operational report for managers: how many appointments there were and how they ended, how full the
//! schedules were, how long patients waited for their appointment, and how long the open pathways have
//! waited. It carries no patient identifier. (For splits by deprivation, age and language, with small cells
//! suppressed, use the analytics feed, CAP-11.)
//!
//! - **Counts reconcile.** Every appointment starting in the range falls in exactly one outcome, so the
//!   outcomes of a row add up to its `total`, and the rows add up to `total_appointments`.
//! - **Utilization is busy slots over all slots** starting in the range, `0` when there are none.
//! - **An empty range gives zeros, never an error.**

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Param, Pool, Stmt};
use jiff::Timestamp;
use patient_administration_system_domain::arith::checked_sum;
use std::collections::BTreeMap;

use crate::db::repositories::rtt::RttRepository;
use crate::models::rtt::compute_active_weeks;
use crate::{Error, Result};

pub use patient_administration_system_domain::reports::*;

pub struct ReportService {
    db: Pool,
}

impl ReportService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }

    pub async fn clinic_activity(
        &self,
        from: Option<Timestamp>,
        to: Option<Timestamp>,
        group: GroupBy,
    ) -> Result<Report> {
        let (from, to) = check_range(from, to, Timestamp::now())?;
        let by_day = group == GroupBy::Day;
        let rows = self.activity_rows(from, to, group).await?;
        let too_large = || Error::internal("a report total is too large to hold");
        let total_appointments = checked_sum(rows.iter().map(|r| r.total)).ok_or_else(too_large)?;
        let total_slots: i64 = checked_sum(rows.iter().map(|r| r.slots)).ok_or_else(too_large)?;
        let busy_slots: i64 =
            checked_sum(rows.iter().map(|r| r.busy_slots)).ok_or_else(too_large)?;
        let lead_days = self.lead_days(from, to).await?;
        let (weeks, by_service, breaching) = self.open_pathways().await?;
        Ok(Report {
            from,
            to,
            group_by: if by_day { "day" } else { "schedule" },
            total_appointments,
            total_slots,
            busy_slots,
            utilization: ratio(busy_slots, total_slots),
            rows,
            lead_time_days: stats(lead_days),
            open_pathway_weeks: stats(weeks),
            breaching_pathways: breaching,
            pathway_weeks: by_service,
        })
    }

    /// One row per day or schedule: appointments by outcome and slot use, with the service of each schedule.
    async fn activity_rows(
        &self,
        from: Timestamp,
        to: Timestamp,
        group: GroupBy,
    ) -> Result<Vec<Row>> {
        let tz = crate::time::zone_name(&crate::inbound::messages::timezone()?);
        let (appt_key, slot_key) = match group {
            GroupBy::Day => (
                "to_char(a.start_datetime AT TIME ZONE $3::text, 'YYYY-MM-DD')",
                "to_char(sl.start_datetime AT TIME ZONE $3::text, 'YYYY-MM-DD')",
            ),
            GroupBy::Schedule => (
                "COALESCE(sl.schedule_id::text, 'unscheduled')",
                "sl.schedule_id::text",
            ),
        };
        let params = |extra_tz: bool| {
            let mut v: Vec<Param> = vec![from.into(), to.into()];
            if extra_tz {
                v.push(tz.clone().into());
            }
            v
        };
        let by_day = group == GroupBy::Day;
        let appts = self
            .db
            .all(Stmt::new(format!(
                    "SELECT {appt_key} AS k, \
                       count(*) FILTER (WHERE a.status IN ('booked','proposed'))::bigint AS booked, \
                       count(*) FILTER (WHERE a.status IN ('arrived','fulfilled'))::bigint AS attended, \
                       count(*) FILTER (WHERE a.status = 'no_show')::bigint AS dna, \
                       count(*) FILTER (WHERE a.status = 'cancelled' AND a.notice_days >= 3)::bigint AS early, \
                       count(*) FILTER (WHERE a.status = 'cancelled' AND (a.notice_days IS NULL OR a.notice_days < 3))::bigint AS late, \
                       count(*)::bigint AS total \
                     FROM appointments a LEFT JOIN slots sl ON sl.id = a.slot_id \
                     WHERE a.deleted_at IS NULL AND a.start_datetime >= $1 AND a.start_datetime < $2 GROUP BY 1"
                ),
                params(by_day),
            ))
.await?;
        let slots = self
            .db
            .all(Stmt::new(format!(
                    "SELECT {slot_key} AS k, count(*)::bigint AS slots, \
                            count(*) FILTER (WHERE sl.status = 'busy')::bigint AS busy \
                     FROM slots sl WHERE sl.start_datetime >= $1 AND sl.start_datetime < $2 GROUP BY 1"
                ),
                params(by_day),
            ))
.await?;

        let mut rows: BTreeMap<String, Row> = BTreeMap::new();
        for r in &appts {
            let key: String = r.col("k")?;
            let row = rows.entry(key.clone()).or_insert_with(|| Row {
                key,
                ..Default::default()
            });
            row.booked = r.col("booked")?;
            row.attended = r.col("attended")?;
            row.did_not_attend = r.col("dna")?;
            row.cancelled_early = r.col("early")?;
            row.cancelled_late = r.col("late")?;
            row.total = r.col("total")?;
        }
        for r in &slots {
            let key: Option<String> = r.col("k")?;
            let Some(key) = key else { continue };
            let row = rows.entry(key.clone()).or_insert_with(|| Row {
                key,
                ..Default::default()
            });
            row.slots = r.col("slots")?;
            row.busy_slots = r.col("busy")?;
        }
        if group == GroupBy::Schedule {
            let ids: Vec<String> = rows
                .keys()
                .filter(|k| *k != "unscheduled")
                .cloned()
                .collect();
            if !ids.is_empty() {
                let svc = self
                    .db
                    .all(Stmt::new("SELECT id::text AS id, service_type FROM schedules WHERE id::text = ANY($1)",
                        [ids.into()],
                    ))
.await?;
                for r in &svc {
                    let id: String = r.col("id")?;
                    if let Some(row) = rows.get_mut(&id) {
                        row.service = r.col("service_type")?;
                    }
                }
            }
        }
        let mut rows: Vec<Row> = rows.into_values().collect();
        for r in &mut rows {
            r.utilization = ratio(r.busy_slots, r.slots);
        }
        Ok(rows)
    }

    /// Days from booking to the visit, for appointments in the range that were ever booked.
    async fn lead_days(&self, from: Timestamp, to: Timestamp) -> Result<Vec<f64>> {
        let leads = self
            .db
            .all(Stmt::new("SELECT (extract(epoch FROM (start_datetime - created_at)) / 86400)::float8 AS d FROM appointments \
                 WHERE deleted_at IS NULL AND start_datetime >= $1 AND start_datetime < $2",
                [from.into(), to.into()],
            ))
.await?;
        let lead_days: Vec<f64> = leads
            .iter()
            .map(|r| r.col::<f64>("d").map(|d| d.max(0.0).floor()))
            .collect::<Result<_>>()?;

        Ok(lead_days)
    }

    /// Open pathways: weeks waited on each (from the clock's own figure), by service, and how many breach.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
    )]
    async fn open_pathways(&self) -> Result<(Vec<f64>, Vec<(String, f64)>, i64)> {
        let paths = RttRepository::open_pathways(&self.db).await?;
        let ids: Vec<uuid::Uuid> = paths.iter().map(|p| p.id).collect();
        let events = RttRepository::events_for_pathways(&self.db, &ids).await?;
        let now = Timestamp::now();
        let mut weeks = Vec::with_capacity(paths.len());
        let mut by_service = Vec::with_capacity(paths.len());
        let mut breaching: i64 = 0;
        for p in paths {
            let events = events.get(&p.id).map_or(&[][..], Vec::as_slice);
            let w = compute_active_weeks(events, now);
            if p.is_breaching(events, now) {
                breaching += 1;
            }
            weeks.push(f64::from(w));
            by_service.push((p.target_service, f64::from(w)));
        }
        Ok((weeks, by_service, breaching))
    }
}
