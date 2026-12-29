//! Clinic session templates (NEW-8): the slot types, the checks on a session's lines, the slots one session makes on a
//! day, and the slots a service needs for its demand. Versions, approval and the counts need the database and live in the
//! server's `clinic_templates` module, which re-exports this one.

use crate::{Error, Result};
use jiff::civil::{Date, DateTime, Time};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The slot types a template line may name (also a database CHECK).
pub const SLOT_TYPES: [&str; 4] = ["new", "follow_up", "urgent", "pifu"];
/// The most slots one session may hold.
pub const MAX_SLOTS_PER_SESSION: i32 = 100;
/// The longest range of days one generate call covers.
pub const MAX_GENERATE_DAYS: i64 = 92;

/// One run of slots of the same type in a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Line {
    pub slot_type: String,
    pub slots: i32,
    #[serde(default)]
    pub ring_fenced: bool,
}

/// What a person proposes as the next version.
#[derive(Debug, Clone)]
pub struct VersionInput {
    /// ISO weekday: 1 Monday to 7 Sunday.
    pub weekday: i16,
    /// Start of the first slot in the configured clinic time zone (`PAS_TIMEZONE`).
    pub start_time: Time,
    pub slot_minutes: i32,
    /// The first day the version applies to.
    pub effective_from: Date,
    pub lines: Vec<Line>,
    pub proposed_by: String,
}

/// One slot a session will make.
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub start: Timestamp,
    pub end: Timestamp,
    pub slot_type: String,
    pub ring_fenced: bool,
}

/// Check a version's lines: at least one, known types, a positive count each, no more than a session holds.
pub fn validate_lines(lines: &[Line]) -> Result<()> {
    if lines.is_empty() {
        return Err(Error::validation("a session needs at least one line"));
    }
    let mut total = 0i32;
    for l in lines {
        if !SLOT_TYPES.contains(&l.slot_type.as_str()) {
            return Err(Error::validation(format!(
                "slot_type must be one of {}",
                SLOT_TYPES.join(", ")
            )));
        }
        if l.slots < 1_i32 {
            return Err(Error::validation("each line needs at least one slot"));
        }
        total = total.checked_add(l.slots).ok_or_else(|| {
            Error::validation(format!(
                "a session holds at most {MAX_SLOTS_PER_SESSION} slots"
            ))
        })?;
    }
    if total > MAX_SLOTS_PER_SESSION {
        return Err(Error::validation(format!(
            "a session holds at most {MAX_SLOTS_PER_SESSION} slots"
        )));
    }
    Ok(())
}

/// The slots one session makes on `date`, or `None` when that local time does not exist that day (the clocks
/// go forward). An ambiguous time (the clocks go back) takes the earlier. Slots run back to back.
pub fn plan_session(
    date: Date,
    start_time: Time,
    slot_minutes: i32,
    lines: &[Line],
    tz: &jiff::tz::TimeZone,
) -> Option<Vec<Planned>> {
    // In the service's time zone (`PAS_TIMEZONE`). A local time the clocks skip is no session; one they repeat
    // is the earlier of the two.
    let local = tz.to_ambiguous_timestamp(DateTime::from_parts(date, start_time));
    if matches!(local.offset(), jiff::tz::AmbiguousOffset::Gap { .. }) {
        return None;
    }
    let first = local.earlier().ok()?;
    let mut out = Vec::new();
    let mut at = first;
    for l in lines {
        for _ in 0_i32..l.slots {
            // A session that would run past the last date a timestamp holds is no session.
            let end = at
                .checked_add(SignedDuration::from_mins(i64::from(slot_minutes)))
                .ok()?;
            out.push(Planned {
                start: at,
                end,
                slot_type: l.slot_type.clone(),
                ring_fenced: l.ring_fenced,
            });
            at = end;
        }
    }
    Some(out)
}

#[derive(Debug, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct VersionView {
    pub version: i32,
    pub weekday: i16,
    #[schema(value_type = String)]
    pub start_time: Time,
    pub slot_minutes: i32,
    pub effective_from: Date,
    pub lines: Vec<Line>,
    pub proposed_by: String,
    #[schema(required = true)]
    pub approved_by: Option<String>,
}

#[derive(Debug, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct TemplateView {
    pub id: Uuid,
    pub schedule_id: Uuid,
    pub name: String,
    pub versions: Vec<VersionView>,
}

#[derive(Debug, Default, Serialize, serde::Deserialize, utoipa::ToSchema, PartialEq)]
pub struct Generated {
    /// Slots made by this call.
    pub created: i64,
    /// Slots the template had already made for these days: left alone.
    pub already_there: i64,
    /// Days in the range on which no approved version applies.
    pub days_without_approved_version: i64,
    /// Days skipped because the session's start time does not exist that day (clocks going forward).
    pub days_skipped_clock_change: i64,
}

/// Slots needed per week for `demand_per_week` new demand when `non_attendance` of booked slots are missed.
/// With no rate (nothing to measure it from), or an impossible one, the demand itself.
#[expect(
    clippy::float_arithmetic,
    reason = "RCA-FLT-2: a planning estimate; the rate is below 1, so the divisor is above zero"
)]
pub fn required_per_week(demand_per_week: f64, non_attendance: Option<f64>) -> f64 {
    match non_attendance {
        Some(r) if (0.0..1.0).contains(&r) => demand_per_week / (1.0 - r),
        _ => demand_per_week,
    }
}

/// To one decimal place, as the report shows a figure.
pub fn round1(x: f64) -> f64 {
    crate::arith::round_to(x, 1)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TypeRow {
    /// `new`, `follow_up`, `urgent`, `pifu`, or `untyped` for slots made without a template.
    pub slot_type: String,
    pub slots: i64,
    pub free: i64,
    pub ring_fenced: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct CapacityReport {
    pub service_type: String,
    pub forward_from: Timestamp,
    pub forward_to: Timestamp,
    pub lookback_from: Timestamp,
    pub by_type: Vec<TypeRow>,
    pub available_slots: i64,
    pub ring_fenced_slots: i64,
    pub available_per_week: f64,
    pub referrals_in_lookback: i64,
    pub demand_per_week: f64,
    pub attended: i64,
    pub missed: i64,
    /// Missed over attended plus missed; `None` when there were none to measure.
    #[schema(required = true)]
    pub non_attendance_rate: Option<f64>,
    pub required_per_week: f64,
    /// Available minus required, per week. Negative means demand is not covered.
    pub gap_per_week: f64,
    pub method: &'static str,
    pub not_computed: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<Line> {
        vec![
            Line {
                slot_type: "new".into(),
                slots: 2,
                ring_fenced: false,
            },
            Line {
                slot_type: "urgent".into(),
                slots: 1,
                ring_fenced: true,
            },
        ]
    }

    fn london() -> jiff::tz::TimeZone {
        crate::time::zone(crate::config::env::EXAMPLE_TIME_ZONE).unwrap()
    }

    #[test]
    fn a_session_runs_back_to_back_in_the_stated_order() {
        let day = jiff::civil::date(2027, 1, 12); // a winter Tuesday: London is UTC
        let p = plan_session(day, jiff::civil::time(9, 0, 0, 0), 20, &lines(), &london()).unwrap();
        let starts: Vec<_> = p
            .iter()
            .map(|s| s.start.strftime("%H:%M").to_string())
            .collect();
        assert_eq!(starts, ["09:00", "09:20", "09:40"]);
        assert_eq!(p[2].end.strftime("%H:%M").to_string(), "10:00");
        assert_eq!(p[2].slot_type, "urgent");
        assert!(p[2].ring_fenced && !p[0].ring_fenced);
    }

    #[test]
    fn a_session_uses_the_clinic_zone_and_the_earlier_repeated_time() {
        let starts = |zone, day, time| {
            let tz = crate::time::zone(zone).unwrap();
            plan_session(day, time, 20, &lines(), &tz).unwrap()[0].start
        };
        use jiff::civil::{date, time};
        assert_eq!(
            starts("Asia/Kathmandu", date(2027, 1, 12), time(0, 15, 0, 0)),
            "2027-01-11T18:30:00Z".parse::<jiff::Timestamp>().unwrap()
        );
        assert_eq!(
            starts("America/New_York", date(2027, 11, 7), time(1, 30, 0, 0)),
            "2027-11-07T05:30:00Z".parse::<jiff::Timestamp>().unwrap()
        );
    }

    #[test]
    fn summer_time_is_an_hour_ahead_of_utc_and_the_missing_hour_is_skipped() {
        let summer = jiff::civil::date(2027, 7, 13);
        let p = plan_session(
            summer,
            jiff::civil::time(9, 0, 0, 0),
            30,
            &lines(),
            &london(),
        )
        .unwrap();
        assert_eq!(p[0].start.strftime("%H:%M").to_string(), "08:00");
        // 2027-03-28 01:30 London does not exist (the clocks go forward at 01:00).
        let gap = jiff::civil::date(2027, 3, 28);
        assert!(
            plan_session(gap, jiff::civil::time(1, 30, 0, 0), 30, &lines(), &london()).is_none()
        );
    }

    #[test]
    fn the_same_inputs_always_plan_the_same_session() {
        let day = jiff::civil::date(2027, 1, 12);
        let t = jiff::civil::time(9, 0, 0, 0);
        assert_eq!(
            plan_session(day, t, 15, &lines(), &london()),
            plan_session(day, t, 15, &lines(), &london())
        );
    }

    #[test]
    fn lines_are_checked() {
        assert!(validate_lines(&[]).is_err());
        assert!(
            validate_lines(&[Line {
                slot_type: "routine".into(),
                slots: 1,
                ring_fenced: false
            }])
            .is_err()
        );
        assert!(
            validate_lines(&[Line {
                slot_type: "new".into(),
                slots: 0,
                ring_fenced: false
            }])
            .is_err()
        );
        assert!(
            validate_lines(&[Line {
                slot_type: "new".into(),
                slots: 101,
                ring_fenced: false
            }])
            .is_err()
        );
        assert!(validate_lines(&lines()).is_ok());
    }

    #[test]
    fn a_session_that_would_run_past_the_last_date_held_is_no_session() {
        // The last day a timestamp holds, late in the evening: the slots cannot all fit before the calendar ends.
        let last = jiff::civil::date(9999, 12, 31);
        assert!(
            plan_session(
                last,
                jiff::civil::time(23, 0, 0, 0),
                600,
                &lines(),
                &london()
            )
            .is_none()
        );
        // The same session a day earlier is fine.
        let day = jiff::civil::date(9999, 12, 30);
        assert!(
            plan_session(day, jiff::civil::time(9, 0, 0, 0), 20, &lines(), &london()).is_some()
        );
    }

    #[test]
    fn a_count_of_slots_too_large_to_add_up_is_refused() {
        assert!(
            validate_lines(&[
                Line {
                    slot_type: "new".into(),
                    slots: i32::MAX,
                    ring_fenced: false
                },
                Line {
                    slot_type: "follow_up".into(),
                    slots: 1,
                    ring_fenced: false
                },
            ])
            .is_err()
        );
    }

    #[test]
    fn required_slots_allow_for_missed_appointments() {
        // 40 referrals a week, one booked slot in ten missed: 40 / 0.9 = 44.4 slots.
        assert!((required_per_week(40.0, Some(0.1)) - 44.444).abs() < 0.001);
        assert_eq!(required_per_week(40.0, Some(0.0)), 40.0);
    }

    #[test]
    fn with_no_usable_rate_the_demand_stands_alone() {
        assert_eq!(required_per_week(40.0, None), 40.0);
        assert_eq!(required_per_week(40.0, Some(1.0)), 40.0);
        assert_eq!(required_per_week(40.0, Some(-0.2)), 40.0);
    }

    #[test]
    fn a_session_may_hold_exactly_its_limit() {
        let full = [Line {
            slot_type: "new".into(),
            slots: MAX_SLOTS_PER_SESSION,
            ring_fenced: false,
        }];
        assert!(validate_lines(&full).is_ok());
    }

    #[test]
    fn a_figure_is_shown_to_one_decimal_place() {
        assert_eq!(round1(44.444), 44.4);
        assert_eq!(round1(-2.26), -2.3);
    }
}
