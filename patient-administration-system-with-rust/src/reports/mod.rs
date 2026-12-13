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
use serde::Serialize;
use std::collections::BTreeMap;

use crate::db::repositories::rtt::RttRepository;
use crate::models::rtt::compute_active_weeks;
use crate::{Error, Result};

const MAX_RANGE_DAYS: i64 = 366;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    Day,
    Schedule,
}

impl GroupBy {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "day" => Some(Self::Day),
            "schedule" => Some(Self::Schedule),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
#[schema(as = ClinicActivityRow)]
pub struct Row {
    pub key: String,
    /// For `schedule` grouping, the service the schedule is for.
    #[schema(required = true)]
    pub service: Option<String>,
    /// Still to happen: booked or proposed.
    pub booked: i64,
    /// Arrived or completed.
    pub attended: i64,
    pub did_not_attend: i64,
    /// Cancelled with three or more days' notice.
    pub cancelled_early: i64,
    /// Cancelled with less.
    pub cancelled_late: i64,
    pub total: i64,
    pub slots: i64,
    pub busy_slots: i64,
    /// `busy_slots / slots`; `null` when there are no slots (RCA-P-3).
    #[schema(required = true)]
    pub utilization: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
#[schema(as = ClinicActivityStats)]
pub struct Stats {
    /// How many values there were. With none, every figure below is `null`, not zero (RCA-P-3).
    pub n: i64,
    #[schema(required = true)]
    pub mean: Option<f64>,
    #[schema(required = true)]
    pub median: Option<f64>,
    #[schema(required = true)]
    pub p90: Option<f64>,
    #[schema(required = true)]
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[schema(as = ClinicActivityReport)]
pub struct Report {
    pub from: Timestamp,
    pub to: Timestamp,
    pub group_by: &'static str,
    pub total_appointments: i64,
    pub total_slots: i64,
    pub busy_slots: i64,
    /// `null` when there are no slots in the range.
    #[schema(required = true)]
    pub utilization: Option<f64>,
    pub rows: Vec<Row>,
    /// Days from booking to the visit, for appointments in the range.
    pub lead_time_days: Stats,
    /// Weeks waited on the pathways open now (not limited to the range).
    pub open_pathway_weeks: Stats,
    pub breaching_pathways: i64,
    /// Weeks waited on each open pathway with the service it waits for. Not serialised: it is for the
    /// tolerances, which judge each service on its own.
    #[serde(skip)]
    pub pathway_weeks: Vec<(String, f64)>,
}

impl Report {
    pub fn to_csv(&self) -> String {
        let fmt_util = |u: Option<f64>| u.map_or_else(String::new, |x| format!("{x:.3}"));
        let fmt_stat = |s: Option<f64>| s.map_or_else(String::new, |x| format!("{x:.2}"));
        let mut out = String::from(
            "key,service,booked,attended,did_not_attend,cancelled_early,cancelled_late,total,slots,busy_slots,utilization,\
             lead_time_n,lead_time_mean,lead_time_median,lead_time_p90,lead_time_max,\
             open_pathway_n,open_pathway_mean,open_pathway_median,open_pathway_p90,open_pathway_max,breaching_pathways\n",
        );
        let sum_col = |f: fn(&Row) -> i64| -> String {
            self.rows
                .iter()
                .try_fold(0_i128, |acc, r| acc.checked_add(i128::from(f(r))))
                .map_or_else(String::new, |n| n.to_string())
        };
        for r in &self.rows {
            let key = patient_administration_system_domain::csv::field(&r.key);
            let svc = patient_administration_system_domain::csv::field(
                r.service.as_deref().unwrap_or(""),
            );
            out.push_str(&format!(
                "{key},{svc},{},{},{},{},{},{},{},{},{},,,,,,,,,,,\n",
                r.booked,
                r.attended,
                r.did_not_attend,
                r.cancelled_early,
                r.cancelled_late,
                r.total,
                r.slots,
                r.busy_slots,
                // An unknown rate is an empty cell, not 0.000.
                fmt_util(r.utilization),
            ));
        }
        out.push_str(&format!(
            "total,,{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            sum_col(|r| r.booked),
            sum_col(|r| r.attended),
            sum_col(|r| r.did_not_attend),
            sum_col(|r| r.cancelled_early),
            sum_col(|r| r.cancelled_late),
            self.total_appointments,
            self.total_slots,
            self.busy_slots,
            fmt_util(self.utilization),
            self.lead_time_days.n,
            fmt_stat(self.lead_time_days.mean),
            fmt_stat(self.lead_time_days.median),
            fmt_stat(self.lead_time_days.p90),
            fmt_stat(self.lead_time_days.max),
            self.open_pathway_weeks.n,
            fmt_stat(self.open_pathway_weeks.mean),
            fmt_stat(self.open_pathway_weeks.median),
            fmt_stat(self.open_pathway_weeks.p90),
            fmt_stat(self.open_pathway_weeks.max),
            self.breaching_pathways,
        ));
        out
    }
}

/// To three places; `None` when there is nothing to divide by (RCA-P-3).
fn ratio(n: i64, of: i64) -> Option<f64> {
    crate::arith::ratio(n, of).map(|r| (r * 1000.0).round() / 1000.0)
}

/// Mean, median, 90th percentile (nearest rank) and maximum. All `None` for no values.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: the early return leaves `n` at least 1, so `max(1) - 1` and `n - 1` cannot underflow"
)]
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "RCA-CONV-4: `n` is the number of samples held in memory, far below 2^53 and i64::MAX, and the rank is a non-negative value at most n"
)]
pub fn stats(mut v: Vec<f64>) -> Stats {
    if v.is_empty() {
        return Stats::default();
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    let at = |p: f64| {
        v.get((((p * n as f64).ceil() as usize).max(1) - 1).min(n - 1))
            .copied()
    };
    let round = |x: f64| (x * 100.0).round() / 100.0;
    Stats {
        n: n as i64,
        mean: Some(round(v.iter().fold(0.0, |total, x| total + x) / n as f64)),
        median: at(0.5).map(round),
        p90: at(0.9).map(round),
        max: v.last().copied().map(round),
    }
}

/// The report's range: `to` defaults to now, `from` to 30 days earlier; at most [`MAX_RANGE_DAYS`].
fn check_range(from: Option<Timestamp>, to: Option<Timestamp>) -> Result<(Timestamp, Timestamp)> {
    let to = to.unwrap_or_else(jiff::Timestamp::now);
    let from = match from {
        Some(f) => f,
        None => crate::time::minus(to, crate::time::days(30))?,
    };
    if to < from {
        return Err(Error::validation("to must not be before from"));
    }
    if to.duration_since(from) > crate::time::try_days(MAX_RANGE_DAYS)? {
        return Err(Error::validation(format!(
            "the range may be at most {MAX_RANGE_DAYS} days"
        )));
    }
    Ok((from, to))
}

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
        let (from, to) = check_range(from, to)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stats_of_nothing_are_absent_not_zero() {
        let s = stats(vec![]);
        assert_eq!(
            (s.n, s.mean, s.median, s.p90, s.max),
            (0, None, None, None, None)
        );
    }

    #[test]
    fn test_stats_use_nearest_rank_percentiles() {
        let s = stats((1..=10).map(f64::from).collect());
        assert_eq!(s.n, 10);
        assert_eq!(s.mean, Some(5.5));
        assert_eq!(s.median, Some(5.0));
        assert_eq!(s.p90, Some(9.0));
        assert_eq!(s.max, Some(10.0));
        assert_eq!(stats(vec![7.0]).median, Some(7.0));
    }

    #[test]
    fn test_ratio_is_absent_for_nothing_and_rounded_otherwise() {
        assert_eq!(ratio(0, 0), None);
        assert_eq!(ratio(0, 4), Some(0.0), "a real zero stays one");
        assert_eq!(ratio(1, 3), Some(0.333));
    }

    #[test]
    fn test_csv_leaves_an_unknown_utilization_empty() {
        let report = Report {
            from: Timestamp::UNIX_EPOCH,
            to: Timestamp::UNIX_EPOCH,
            group_by: "day",
            total_appointments: 1,
            total_slots: 0,
            busy_slots: 0,
            utilization: None,
            rows: vec![Row {
                key: "d".into(),
                total: 1,
                ..Default::default()
            }],
            lead_time_days: Stats::default(),
            open_pathway_weeks: Stats::default(),
            breaching_pathways: 0,
            pathway_weeks: Vec::new(),
        };
        let csv = report.to_csv();
        assert_eq!(csv.lines().nth(1), Some("d,,0,0,0,0,0,1,0,0,,,,,,,,,,,,"));
        assert_eq!(
            csv.lines().nth(2),
            Some("total,,0,0,0,0,0,1,0,0,,0,,,,,0,,,,,0")
        );
    }

    #[test]
    fn test_csv_includes_summary_stats_and_zero_utilization() {
        let report = Report {
            from: Timestamp::UNIX_EPOCH,
            to: Timestamp::UNIX_EPOCH,
            group_by: "schedule",
            total_appointments: 0,
            total_slots: 4,
            busy_slots: 0,
            utilization: Some(0.0),
            rows: Vec::new(),
            lead_time_days: Stats {
                n: 2,
                mean: Some(0.0),
                median: Some(0.0),
                p90: Some(0.0),
                max: Some(0.0),
            },
            open_pathway_weeks: Stats {
                n: 3,
                mean: Some(12.34),
                median: Some(10.0),
                p90: Some(20.0),
                max: Some(25.5),
            },
            breaching_pathways: 1,
            pathway_weeks: Vec::new(),
        };
        let csv = report.to_csv();
        let mut rdr = csv::Reader::from_reader(csv.as_bytes());
        assert_eq!(rdr.headers().unwrap().len(), 22);
        let rows: Vec<csv::StringRecord> = rdr.records().map(|r| r.unwrap()).collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(&rows[0][0], "total");
        assert_eq!(&rows[0][10], "0.000", "real zero stays formatted");
        assert_eq!(&rows[0][11], "2");
        assert_eq!(&rows[0][12], "0.00");
        assert_eq!(&rows[0][16], "3");
        assert_eq!(&rows[0][17], "12.34");
        assert_eq!(&rows[0][21], "1");
    }

    #[test]
    fn test_csv_defuses_formulas() {
        assert_eq!(
            patient_administration_system_domain::csv::field("=1+1"),
            "'=1+1"
        );
        assert_eq!(
            patient_administration_system_domain::csv::field("a,b"),
            "\"a,b\""
        );
        assert_eq!(GroupBy::parse("day"), Some(GroupBy::Day));
        assert_eq!(GroupBy::parse("schedule"), Some(GroupBy::Schedule));
        assert_eq!(GroupBy::parse("other"), None);
    }
}
