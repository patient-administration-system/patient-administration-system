//! Activity and performance reporting (CORE-7): the shape of the report, its figures, its range and its CSV. Counting needs
//! the database and lives in the server's `reports` module, which re-exports this one.

use crate::{Error, Result};
use jiff::Timestamp;
use serde::Serialize;

/// The longest range one report may cover.
pub const MAX_RANGE_DAYS: i64 = 366;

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
            let key = crate::csv::field(&r.key);
            let svc = crate::csv::field(r.service.as_deref().unwrap_or(""));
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
pub fn ratio(n: i64, of: i64) -> Option<f64> {
    crate::arith::ratio(n, of).map(|r| crate::arith::round_to(r, 3))
}

/// Mean, median, 90th percentile (nearest rank) and maximum. All `None` for no values.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: `max(1) - 1` cannot underflow"
)]
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "RCA-CONV-4: `n` is the number of samples held in memory, far below 2^53 and i64::MAX, and the rank is a non-negative value at most n"
)]
#[expect(
    clippy::float_arithmetic,
    reason = "RCA-FLT-2: means and ranks of samples held in memory; the count is above zero after the early return"
)]
pub fn stats(mut v: Vec<f64>) -> Stats {
    if v.is_empty() {
        return Stats::default();
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    let at = |p: f64| v.get(((p * n as f64).ceil() as usize).max(1) - 1).copied();
    let round = |x: f64| crate::arith::round_to(x, 2);
    Stats {
        n: n as i64,
        mean: Some(round(v.iter().fold(0.0, |total, x| total + x) / n as f64)),
        median: at(0.5).map(round),
        p90: at(0.9).map(round),
        max: v.last().copied().map(round),
    }
}

/// The report's range: `to` defaults to `now`, `from` to 30 days earlier; at most [`MAX_RANGE_DAYS`].
pub fn check_range(
    from: Option<Timestamp>,
    to: Option<Timestamp>,
    now: Timestamp,
) -> Result<(Timestamp, Timestamp)> {
    let to = to.unwrap_or(now);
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
        let rows: Vec<Vec<&str>> = csv.lines().map(|l| l.split(',').collect()).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].len(), rows[1].len()), (22, 22));
        assert_eq!(rows[1][0], "total");
        assert_eq!(rows[1][10], "0.000", "real zero stays formatted");
        assert_eq!(rows[1][11], "2");
        assert_eq!(rows[1][12], "0.00");
        assert_eq!(rows[1][16], "3");
        assert_eq!(rows[1][17], "12.34");
        assert_eq!(rows[1][21], "1");
    }

    #[test]
    fn test_csv_defuses_formulas() {
        assert_eq!(crate::csv::field("=1+1"), "'=1+1");
        assert_eq!(crate::csv::field("a,b"), "\"a,b\"");
        assert_eq!(GroupBy::parse("day"), Some(GroupBy::Day));
        assert_eq!(GroupBy::parse("schedule"), Some(GroupBy::Schedule));
        assert_eq!(GroupBy::parse("other"), None);
    }

    #[test]
    fn a_range_defaults_to_the_last_thirty_days_and_has_a_longest() {
        let now = Timestamp::UNIX_EPOCH + crate::time::days(1000);
        let month = now - crate::time::days(30);
        assert_eq!(check_range(None, None, now).unwrap(), (month, now));
        let longest = now - crate::time::try_days(MAX_RANGE_DAYS).unwrap();
        assert!(check_range(Some(longest), None, now).is_ok());
        let second = jiff::SignedDuration::from_secs(1);
        assert!(check_range(Some(longest - second), None, now).is_err());
        assert!(check_range(Some(now), Some(now), now).is_ok());
        assert!(check_range(Some(now + second), Some(now), now).is_err());
    }
}
