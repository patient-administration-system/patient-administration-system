//! How late a follow-up is (NEW-15): the share of its interval a patient has waited past the target, the band that falls
//! in, and the shape of the report. Setting a target and counting need the database and live in the server's
//! `follow_up_delay` module, which re-exports this one.

use crate::analytics::Cell;
use jiff::civil::Date;
use serde::Serialize;

/// The delay bands, in order.
pub const BANDS: [&str; 4] = ["on_time", "under_50", "50_to_99", "100_or_more"];

/// How far past its target an entry is, in whole percent of the target interval (0 when not past it).
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: `past` is a count of days between two calendar dates, under 3.7 million, so times 100 fits an i64; `interval` is at least 1, so the division is defined"
)]
#[expect(
    clippy::integer_division,
    reason = "RCA-DIV-3: a whole percent is wanted, rounded down: 49.9% late is in the band under 50"
)]
pub fn delay_percent(added: Date, target: Date, today: Date) -> i64 {
    let past = crate::time::day_count(target, today);
    if past <= 0 {
        return 0;
    }
    // A target on the day the entry was added (or before it) counts as a one-day interval.
    let interval = crate::time::day_count(added, target).max(1);
    past * 100 / interval
}

/// The band a delay falls in.
pub fn band(percent: i64) -> &'static str {
    match percent {
        ..=0 => "on_time",
        1..=49 => "under_50",
        50..=99 => "50_to_99",
        _ => "100_or_more",
    }
}

/// The report: one cell per (booked, band), small ones withheld, and the total.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct DelayReport {
    pub as_of: Date,
    pub k: i64,
    /// Every follow-up entry with a target that is waiting or booked. `None` when it is itself a group under `k`
    /// (FR-90).
    #[schema(required = true)]
    pub total: Option<i64>,
    pub cells: Vec<Cell>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: i32) -> Date {
        jiff::civil::date(2030, 1, 1) + crate::time::days(day)
    }

    #[test]
    fn eight_weeks_waited_against_a_four_week_target_is_100_percent_delayed() {
        assert_eq!(delay_percent(d(0), d(28), d(56)), 100);
        assert_eq!(band(100), "100_or_more");
    }

    #[test]
    fn on_or_before_the_target_is_on_time() {
        assert_eq!(delay_percent(d(0), d(28), d(28)), 0);
        assert_eq!(delay_percent(d(0), d(28), d(1)), 0);
        assert_eq!(band(0), "on_time");
    }

    #[test]
    fn the_bands_meet_without_gaps() {
        assert_eq!(delay_percent(d(0), d(28), d(29)), 3);
        assert_eq!(band(1), "under_50");
        assert_eq!(band(49), "under_50");
        assert_eq!(band(50), "50_to_99");
        assert_eq!(band(99), "50_to_99");
        assert_eq!(delay_percent(d(0), d(28), d(42)), 50);
    }

    #[test]
    fn a_target_on_the_day_it_was_set_counts_as_a_one_day_interval() {
        assert_eq!(delay_percent(d(0), d(0), d(1)), 100);
        assert_eq!(delay_percent(d(5), d(0), d(2)), 200);
    }
}
