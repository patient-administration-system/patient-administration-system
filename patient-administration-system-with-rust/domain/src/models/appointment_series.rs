//! Appointment series — recurring appointments (v0.9).
//!
//! An [`AppointmentSeries`] is a *plan* that expands into concrete
//! [`crate::models::appointment::Appointment`] rows at create time. The
//! recurrence rule is a deliberately narrow subset of RFC 5545: `FREQ` of
//! `Daily` / `Weekly` / `Monthly`, an `INTERVAL` of 1+, an optional
//! weekly `BYDAY` set, and exactly one of `COUNT` or `UNTIL` for
//! termination. Yearly, sub-daily, `BYMONTHDAY`, etc. are explicitly
//! out of v0.9 scope.
//!
//! Each generated occurrence is a normal `Appointment` row with
//! `series_id = Some(<series.id>)`, `slot_id = None`, and status
//! `Booked`. Per-patient overlap checking still applies — series
//! creation is **atomic**: a single occurrence that conflicts rolls
//! back the whole transaction. Pair with `POST /api/appointment-
//! series/preview` to dry-run the datetimes before commit.

use jiff::{
    Span, Timestamp,
    civil::{Date, Weekday},
    tz::TimeZone,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Error, Result};

/// Hard cap on the number of occurrences any one series may carry. Set
/// to 200 because (a) a daily appointment for two years already hits
/// 730, which is far beyond clinically sensible; (b) the create path
/// runs N per-patient overlap queries and N insert statements in one
/// transaction — bounding N bounds blast radius.
pub const MAX_OCCURRENCES: u32 = 200;

/// Recurrence frequency. RFC 5545's `FREQ`, minus the variants v0.9
/// does not implement (yearly, hourly, minutely, secondly).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Frequency {
    Daily,
    Weekly,
    Monthly,
}

/// Termination condition for a recurrence rule. Exactly one of `Count`
/// or `Until` is present; never both, never neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecurrenceEnd {
    /// Exactly N occurrences (including the first one at
    /// `series.start_datetime`). Must be `>= 1`.
    Count { count: u32 },
    /// Stop after this datetime (inclusive — occurrences whose start
    /// is `<= until` are kept). Must be `>= series.start_datetime`.
    Until {
        #[serde(deserialize_with = "crate::entry_time::required")]
        until: Timestamp,
    },
}

/// One recurrence rule. Mirrors RFC 5545 fields but in struct form
/// rather than the iCal string syntax — we never round-trip to the
/// wire format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RecurrenceRule {
    pub frequency: Frequency,
    /// Every N units of `frequency`. `1` = every day/week/month.
    /// Must be `>= 1`.
    pub interval: u32,
    /// For `Frequency::Weekly` only: restrict to these weekdays. When
    /// empty / `None`, the series fires on the same weekday as
    /// `start_datetime`. Ignored for Daily / Monthly.
    #[serde(default, with = "crate::time::weekdays_opt_serde")]
    #[schema(value_type = Option<Vec<String>>, example = json!(["Mon", "Wed"]))]
    pub by_weekday: Option<Vec<Weekday>>,
    pub end: RecurrenceEnd,
}

impl RecurrenceRule {
    /// Lightweight validation. `compute_occurrences` re-validates and
    /// also enforces [`MAX_OCCURRENCES`].
    pub fn validate(&self) -> Result<()> {
        if self.interval == 0 {
            return Err(Error::validation("recurrence interval must be >= 1"));
        }
        match &self.end {
            RecurrenceEnd::Count { count } if *count == 0 => {
                Err(Error::validation("recurrence count must be >= 1"))
            }
            _ => Ok(()),
        }?;
        if let Some(days) = &self.by_weekday
            && self.frequency != Frequency::Weekly
            && !days.is_empty()
        {
            return Err(Error::validation(
                "by_weekday is only meaningful for Frequency::Weekly",
            ));
        }
        Ok(())
    }
}

crate::string_enum! {
    /// Status of an appointment series. Individual occurrence statuses live
    /// on the [`Appointment`](crate::models::appointment::Appointment) rows themselves.
    pub enum SeriesStatus {
        Active = "active",
        Cancelled = "cancelled",
    }
}

/// The series record. A series row plus N appointment rows are written
/// in one DB transaction at create time.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct AppointmentSeries {
    pub id: Uuid,
    pub person_id: Uuid,
    #[schema(required = true)]
    pub worker_id: Option<Uuid>,
    pub service_type: String,
    /// First occurrence's start time. Subsequent occurrences are
    /// computed as offsets from this.
    pub start_datetime: Timestamp,
    /// Per-occurrence duration. Each generated appointment ends at
    /// `start + duration_minutes`.
    pub duration_minutes: u32,
    pub rule: RecurrenceRule,
    pub status: SeriesStatus,
    #[schema(required = true)]
    pub reason: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl AppointmentSeries {
    pub fn new(
        person_id: Uuid,
        service_type: impl Into<String>,
        start_datetime: Timestamp,
        duration_minutes: u32,
        rule: RecurrenceRule,
    ) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            person_id,
            worker_id: None,
            service_type: service_type.into(),
            start_datetime,
            duration_minutes,
            rule,
            status: SeriesStatus::Active,
            reason: None,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Generate the concrete occurrence datetimes for a recurrence rule, in the clinic's time zone.
///
/// `start` is the first occurrence (unless weekdays are named and it is not on one); subsequent ones step forward per
/// `rule.frequency` × `rule.interval` (with `by_weekday` filtering for
/// `Weekly`), **by date and at the same local time**, so a 09:00 visit is at 09:00 on both sides of a change of the
/// clocks and of a new year (FR-268). A time the clocks skip is taken an hour later that day, and one they repeat is
/// the first of the two.
///
/// For `Weekly`, weeks are counted from the Monday of the first visit's week. For `Monthly`, the
/// day-of-month is preserved where possible; when the target month is shorter (e.g. Jan 31 → Feb 28),
/// the date is clamped to the last day of that month.
///
/// Returns `Error::Validation` if the rule itself is malformed or if
/// the expanded series would exceed [`MAX_OCCURRENCES`]. The `Until`
/// variant terminates early once the next candidate would exceed
/// `until`. The end of the calendar ends the series.
pub fn compute_occurrences(
    rule: &RecurrenceRule,
    start: Timestamp,
    tz: &TimeZone,
) -> Result<Vec<Timestamp>> {
    rule.validate()?;

    // Cap-check `Count` up front so a 5000-count rule doesn't burn 5000
    // loop iterations before failing.
    if let RecurrenceEnd::Count { count } = &rule.end
        && *count > MAX_OCCURRENCES
    {
        return Err(Error::validation(format!(
            "recurrence count {count} exceeds MAX_OCCURRENCES ({MAX_OCCURRENCES})"
        )));
    }
    if let RecurrenceEnd::Until { until } = &rule.end
        && *until < start
    {
        return Err(Error::validation(
            "recurrence `until` must be >= series start_datetime",
        ));
    }

    let first = crate::time::date_in(start, tz);
    let mut out: Vec<Timestamp> = Vec::new();
    for date in dates_of(rule, first) {
        if matches!(&rule.end, RecurrenceEnd::Count { count } if !usize::try_from(*count).is_ok_and(|n| out.len() < n))
        {
            break;
        }
        let at = if date == first {
            start
        } else {
            match date
                .to_datetime(start.to_zoned_datetime(tz.clone()).time())
                .to_zoned_datetime(tz.clone())
            {
                Ok(at) => at.timestamp(),
                Err(_) => break, // the calendar ends
            }
        };
        if matches!(&rule.end, RecurrenceEnd::Until { until } if at > *until) {
            break;
        }
        out.push(at);
        // More occurrences than MAX_OCCURRENCES is an error, however the count is held.
        if !u32::try_from(out.len()).is_ok_and(|n| n <= MAX_OCCURRENCES) {
            return Err(Error::validation(format!(
                "expanded recurrence exceeds MAX_OCCURRENCES ({MAX_OCCURRENCES})"
            )));
        }
    }
    Ok(out)
}

/// The dates of a rule from `first`, in order, until the calendar ends. `first` is one of them unless the rule names
/// weekdays and it is not on one.
fn dates_of(rule: &RecurrenceRule, first: Date) -> Box<dyn Iterator<Item = Date>> {
    let every = i64::from(rule.interval);
    let step = move |from: Date, span: std::result::Result<Span, jiff::Error>| {
        span.ok().and_then(|span| from.checked_add(span).ok())
    };
    match rule.frequency {
        Frequency::Daily => Box::new(std::iter::successors(Some(first), move |d| {
            step(*d, Span::new().try_days(every))
        })),
        Frequency::Monthly => Box::new(std::iter::successors(Some(first), move |d| {
            step(*d, Span::new().try_months(every))
        })),
        Frequency::Weekly => {
            // With no weekdays named, the first visit's own.
            let mut offsets: Vec<i8> = match &rule.by_weekday {
                Some(days) if !days.is_empty() => {
                    days.iter().map(|d| d.to_monday_zero_offset()).collect()
                }
                _ => vec![first.weekday().to_monday_zero_offset()],
            };
            offsets.sort_unstable();
            offsets.dedup();
            let back = i64::from(first.weekday().to_monday_zero_offset());
            let monday = Span::new()
                .try_days(back)
                .ok()
                .and_then(|span| first.checked_sub(span).ok());
            Box::new(
                std::iter::successors(monday, move |m| step(*m, Span::new().try_weeks(every)))
                    .flat_map(move |monday| {
                        offsets
                            .iter()
                            .filter_map(|o| step(monday, Span::new().try_days(i64::from(*o))))
                            .collect::<Vec<_>>()
                    })
                    .filter(move |d| *d >= first),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(y: i16, m: i8, d: i8, h: i8) -> Timestamp {
        crate::time::utc(y, m, d, h, 0, 0)
    }

    #[test]
    fn test_compute_occurrences_daily_count_5() {
        let rule = RecurrenceRule {
            frequency: Frequency::Daily,
            interval: 1,
            by_weekday: None,
            end: RecurrenceEnd::Count { count: 5 },
        };
        let out = compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC).unwrap();
        assert_eq!(out.len(), 5);
        assert_eq!(out[0], dt(2026, 6, 1, 9));
        assert_eq!(out[4], dt(2026, 6, 5, 9));
    }

    #[test]
    fn test_compute_occurrences_daily_interval_3() {
        let rule = RecurrenceRule {
            frequency: Frequency::Daily,
            interval: 3,
            by_weekday: None,
            end: RecurrenceEnd::Count { count: 3 },
        };
        let out = compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC).unwrap();
        assert_eq!(
            out,
            vec![dt(2026, 6, 1, 9), dt(2026, 6, 4, 9), dt(2026, 6, 7, 9)]
        );
    }

    #[test]
    fn test_compute_occurrences_weekly_default_same_weekday() {
        // 2026-06-01 is a Monday. Weekly with no by_weekday should fire
        // every Monday.
        let rule = RecurrenceRule {
            frequency: Frequency::Weekly,
            interval: 1,
            by_weekday: None,
            end: RecurrenceEnd::Count { count: 4 },
        };
        let out = compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC).unwrap();
        assert_eq!(out.len(), 4);
        for d in &out {
            assert_eq!(crate::time::utc_date(*d).weekday(), Weekday::Monday);
        }
        assert_eq!(out[3], dt(2026, 6, 22, 9));
    }

    #[test]
    fn test_compute_occurrences_weekly_by_weekday_mwf() {
        // 2026-06-01 is a Monday. Weekly Mon/Wed/Fri, count=6 → two weeks
        // of MWF appointments.
        let rule = RecurrenceRule {
            frequency: Frequency::Weekly,
            interval: 1,
            by_weekday: Some(vec![Weekday::Monday, Weekday::Wednesday, Weekday::Friday]),
            end: RecurrenceEnd::Count { count: 6 },
        };
        let out = compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC).unwrap();
        assert_eq!(out.len(), 6);
        assert_eq!(
            out,
            vec![
                dt(2026, 6, 1, 9),  // Mon
                dt(2026, 6, 3, 9),  // Wed
                dt(2026, 6, 5, 9),  // Fri
                dt(2026, 6, 8, 9),  // Mon
                dt(2026, 6, 10, 9), // Wed
                dt(2026, 6, 12, 9), // Fri
            ]
        );
    }

    #[test]
    fn a_weekly_series_with_an_empty_list_of_weekdays_repeats_on_its_own() {
        let rule = RecurrenceRule {
            frequency: Frequency::Weekly,
            interval: 1,
            by_weekday: Some(vec![]),
            end: RecurrenceEnd::Count { count: 2 },
        };
        let out = compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC).unwrap();
        assert_eq!(out, vec![dt(2026, 6, 1, 9), dt(2026, 6, 8, 9)]);
    }

    #[test]
    fn a_series_of_exactly_the_most_visits_is_allowed() {
        let rule = RecurrenceRule {
            frequency: Frequency::Daily,
            interval: 1,
            by_weekday: None,
            end: RecurrenceEnd::Count {
                count: MAX_OCCURRENCES,
            },
        };
        let out = compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC).unwrap();
        assert_eq!(u32::try_from(out.len()).unwrap(), MAX_OCCURRENCES);
    }

    #[test]
    fn test_compute_occurrences_weekly_until_terminates() {
        let rule = RecurrenceRule {
            frequency: Frequency::Weekly,
            interval: 1,
            by_weekday: None,
            end: RecurrenceEnd::Until {
                until: dt(2026, 6, 14, 9),
            },
        };
        let out = compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC).unwrap();
        // Mondays 6/1, 6/8 (6/15 is past until).
        assert_eq!(out, vec![dt(2026, 6, 1, 9), dt(2026, 6, 8, 9)]);
    }

    #[test]
    fn test_compute_occurrences_monthly_clamps_to_short_month() {
        // Jan 31, +1 month → Feb 28 (2026 is not a leap year),
        // +1 month → Mar 28 (the clamped day is kept).
        let rule = RecurrenceRule {
            frequency: Frequency::Monthly,
            interval: 1,
            by_weekday: None,
            end: RecurrenceEnd::Count { count: 3 },
        };
        let out = compute_occurrences(&rule, dt(2026, 1, 31, 9), &TimeZone::UTC).unwrap();
        assert_eq!(out[0], dt(2026, 1, 31, 9));
        assert_eq!(out[1], dt(2026, 2, 28, 9));
        // month arithmetic preserves the *clamped* day,
        // not the original 31 — Feb 28 + 1 month = Mar 28.
        assert_eq!(out[2], dt(2026, 3, 28, 9));
    }

    #[test]
    fn test_compute_occurrences_rejects_zero_interval() {
        let rule = RecurrenceRule {
            frequency: Frequency::Daily,
            interval: 0,
            by_weekday: None,
            end: RecurrenceEnd::Count { count: 5 },
        };
        assert!(matches!(
            compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC),
            Err(Error::Validation(_))
        ));
    }

    #[test]
    fn test_compute_occurrences_rejects_zero_count() {
        let rule = RecurrenceRule {
            frequency: Frequency::Daily,
            interval: 1,
            by_weekday: None,
            end: RecurrenceEnd::Count { count: 0 },
        };
        assert!(matches!(
            compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC),
            Err(Error::Validation(_))
        ));
    }

    #[test]
    fn test_compute_occurrences_rejects_oversize_count() {
        let rule = RecurrenceRule {
            frequency: Frequency::Daily,
            interval: 1,
            by_weekday: None,
            end: RecurrenceEnd::Count {
                count: MAX_OCCURRENCES + 1,
            },
        };
        assert!(matches!(
            compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC),
            Err(Error::Validation(_))
        ));
    }

    #[test]
    fn test_compute_occurrences_rejects_until_before_start() {
        let rule = RecurrenceRule {
            frequency: Frequency::Daily,
            interval: 1,
            by_weekday: None,
            end: RecurrenceEnd::Until {
                until: dt(2026, 5, 30, 9),
            },
        };
        assert!(matches!(
            compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC),
            Err(Error::Validation(_))
        ));
    }

    #[test]
    fn test_compute_occurrences_rejects_by_weekday_on_daily() {
        let rule = RecurrenceRule {
            frequency: Frequency::Daily,
            interval: 1,
            by_weekday: Some(vec![Weekday::Monday]),
            end: RecurrenceEnd::Count { count: 3 },
        };
        assert!(matches!(
            compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC),
            Err(Error::Validation(_))
        ));
    }

    #[test]
    fn test_appointment_series_new_defaults_active() {
        let s = AppointmentSeries::new(
            Uuid::new_v4(),
            "cardiology",
            dt(2026, 6, 1, 9),
            30,
            RecurrenceRule {
                frequency: Frequency::Weekly,
                interval: 1,
                by_weekday: None,
                end: RecurrenceEnd::Count { count: 4 },
            },
        );
        assert_eq!(s.status, SeriesStatus::Active);
        assert_eq!(s.duration_minutes, 30);
        assert!(s.worker_id.is_none());
    }

    #[test]
    fn a_step_past_the_end_of_the_calendar_ends_the_series_instead_of_panicking() {
        let last = Timestamp::MAX - crate::time::days(1);
        for frequency in [Frequency::Daily, Frequency::Weekly, Frequency::Monthly] {
            let rule = RecurrenceRule {
                frequency,
                interval: u32::MAX,
                by_weekday: None,
                end: RecurrenceEnd::Count { count: 5 },
            };
            let out = compute_occurrences(&rule, last, &TimeZone::UTC).expect("expands");
            assert_eq!(out.first().copied(), Some(last));
            assert!(
                out.len() < 5,
                "{frequency:?}: the series stops at the end of the calendar"
            );
        }
    }

    #[test]
    fn until_ranges_exceeding_max_occurrences_are_rejected_for_every_frequency() {
        for (frequency, until) in [
            (Frequency::Daily, dt(2028, 1, 1, 9)),
            (Frequency::Weekly, dt(2035, 1, 1, 9)),
            (Frequency::Monthly, dt(2060, 1, 1, 9)),
        ] {
            let rule = RecurrenceRule {
                frequency,
                interval: 1,
                by_weekday: None,
                end: RecurrenceEnd::Until { until },
            };
            assert!(
                matches!(
                    compute_occurrences(&rule, dt(2026, 6, 1, 9), &TimeZone::UTC),
                    Err(Error::Validation(_))
                ),
                "{frequency:?}"
            );
        }
    }

    /// FND-9: the week number was the calendar year times 53 plus the ISO week, which jumps at new year.
    #[test]
    fn a_weekly_series_keeps_its_weeks_over_every_new_year() {
        let mut day = jiff::civil::date(2026, 1, 1);
        while day.year() < 2031 {
            let start = crate::time::start_of_utc_day(day);
            for interval in 1..=4_u32 {
                let rule = RecurrenceRule {
                    frequency: Frequency::Weekly,
                    interval,
                    by_weekday: None,
                    end: RecurrenceEnd::Count { count: 12 },
                };
                let out = compute_occurrences(&rule, start, &TimeZone::UTC).unwrap();
                let apart = crate::time::days(7 * i32::try_from(interval).unwrap());
                assert_eq!(out.len(), 12, "{day} every {interval}");
                for pair in out.windows(2) {
                    assert_eq!(pair[1].duration_since(pair[0]), apart, "{day}");
                }
            }
            day = day.tomorrow().unwrap();
        }
    }

    /// FND-9: with weekdays named, only weeks an exact number of intervals from the first are used.
    #[test]
    fn a_fortnightly_series_on_two_days_skips_the_week_between_over_new_year() {
        let rule = RecurrenceRule {
            frequency: Frequency::Weekly,
            interval: 2,
            by_weekday: Some(vec![Weekday::Friday, Weekday::Tuesday, Weekday::Tuesday]),
            end: RecurrenceEnd::Count { count: 5 },
        };
        // Tuesday 22 December 2026.
        let out = compute_occurrences(&rule, dt(2026, 12, 22, 9), &TimeZone::UTC).unwrap();
        assert_eq!(
            out,
            vec![
                dt(2026, 12, 22, 9),
                dt(2026, 12, 25, 9),
                dt(2027, 1, 5, 9),
                dt(2027, 1, 8, 9),
                dt(2027, 1, 19, 9),
            ]
        );
    }

    #[test]
    fn a_start_on_a_weekday_that_is_not_named_is_not_a_visit() {
        let mut rule = RecurrenceRule {
            frequency: Frequency::Weekly,
            interval: 1,
            by_weekday: Some(vec![Weekday::Monday]),
            end: RecurrenceEnd::Count { count: 2 },
        };
        // A Friday.
        let start = dt(2026, 12, 25, 9);
        let out = compute_occurrences(&rule, start, &TimeZone::UTC).unwrap();
        assert_eq!(out, vec![dt(2026, 12, 28, 9), dt(2027, 1, 4, 9)]);
        rule.end = RecurrenceEnd::Until { until: start };
        let out = compute_occurrences(&rule, start, &TimeZone::UTC).unwrap();
        assert!(out.is_empty());
    }

    /// FND-17: the same time on the clock, not the same number of hours apart.
    #[test]
    fn a_series_stays_at_its_local_time_when_the_clocks_change() {
        let tz = crate::time::zone("Europe/Paris").unwrap();
        let start = jiff::civil::date(2027, 1, 4)
            .at(9, 0, 0, 0)
            .to_zoned_datetime(tz.clone())
            .unwrap()
            .timestamp();
        for (frequency, interval, count) in [
            (Frequency::Daily, 5, 80),
            (Frequency::Weekly, 1, 52),
            (Frequency::Monthly, 1, 13),
        ] {
            let rule = RecurrenceRule {
                frequency,
                interval,
                by_weekday: None,
                end: RecurrenceEnd::Count { count },
            };
            let out = compute_occurrences(&rule, start, &tz).unwrap();
            assert_eq!(out.len(), usize::try_from(count).unwrap());
            let mut offsets = std::collections::BTreeSet::new();
            for at in out {
                let local = at.to_zoned_datetime(tz.clone());
                assert_eq!(
                    local.time(),
                    jiff::civil::time(9, 0, 0, 0),
                    "{frequency:?} {local}"
                );
                offsets.insert(local.offset().seconds());
            }
            assert_eq!(offsets.len(), 2, "{frequency:?} crosses a clock change");
        }
    }
}
