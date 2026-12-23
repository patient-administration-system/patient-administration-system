//! Patient-led rebooking (CAP-5): which of the free slots a patient is offered. Finding free slots, storing an offer and
//! taking one need the database and live in the server's `rebooking` module, which re-exports this one.

use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

/// How many alternatives to offer.
pub const OFFER_SIZE: usize = 3;

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema, PartialEq, Eq)]
pub struct OfferedSlot {
    pub slot_id: Uuid,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Offer {
    /// `None` when there was nothing to offer; the caller then hands the patient to a person.
    #[schema(required = true)]
    pub offer_id: Option<Uuid>,
    pub appointment_id: Uuid,
    #[schema(required = true)]
    pub expires_at: Option<Timestamp>,
    pub time_zone: String,
    pub options: Vec<OfferedSlot>,
}

fn part_of_day(at: Timestamp, tz: &jiff::tz::TimeZone) -> u8 {
    match at.to_zoned_datetime(tz.clone()).hour() {
        0..=11 => 0,
        12..=16 => 1,
        _ => 2,
    }
}

/// Choose up to `n` slots from `candidates` (sorted by start): prefer a new day and a new part of the day,
/// then a new day, then anything, always soonest first. The result is in time order.
pub fn spread(candidates: &[OfferedSlot], tz: &jiff::tz::TimeZone, n: usize) -> Vec<OfferedSlot> {
    let day = |s: &OfferedSlot| s.starts_at.to_zoned_datetime(tz.clone()).date();
    let mut chosen: Vec<OfferedSlot> = Vec::new();
    while chosen.len() < n {
        let fresh = |s: &&OfferedSlot| !chosen.iter().any(|c| c.slot_id == s.slot_id);
        let new_day = |s: &OfferedSlot| !chosen.iter().any(|c| day(c) == day(s));
        let new_part = |s: &OfferedSlot| {
            !chosen
                .iter()
                .any(|c| part_of_day(c.starts_at, tz) == part_of_day(s.starts_at, tz))
        };
        let pick = candidates
            .iter()
            .filter(fresh)
            .find(|s| new_day(s) && new_part(s))
            .or_else(|| candidates.iter().filter(fresh).find(|s| new_day(s)))
            .or_else(|| candidates.iter().find(|s| fresh(s)))
            .cloned();
        match pick {
            Some(p) => chosen.push(p),
            None => break,
        }
    }
    chosen.sort_by_key(|s| s.starts_at);
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::SignedDuration;

    fn at(day: i8, hour: i8) -> OfferedSlot {
        let t = crate::time::utc(2030, 1, day, hour, 0, 0);
        OfferedSlot {
            slot_id: Uuid::new_v4(),
            starts_at: t,
            ends_at: t + SignedDuration::from_mins(15),
        }
    }

    #[test]
    fn test_spread_prefers_other_days_and_parts_of_day() {
        // Plenty on Monday morning, then one Tuesday afternoon and one Wednesday evening.
        let c = vec![at(7, 9), at(7, 10), at(7, 11), at(8, 14), at(9, 18)];
        let got = spread(&c, &jiff::tz::TimeZone::UTC, 3);
        assert_eq!(
            got.iter().map(|s| s.starts_at).collect::<Vec<_>>(),
            vec![c[0].starts_at, c[3].starts_at, c[4].starts_at]
        );
    }

    /// A later day in another part of the day comes before a sooner day in the same part.
    #[test]
    fn test_spread_prefers_a_new_part_of_the_day_to_a_sooner_day() {
        let c = vec![at(7, 9), at(8, 10), at(9, 14)];
        let got = spread(&c, &jiff::tz::TimeZone::UTC, 2);
        let ids: Vec<_> = got.iter().map(|s| s.slot_id).collect();
        assert_eq!(ids, vec![c[0].slot_id, c[2].slot_id]);
    }

    #[test]
    fn test_spread_falls_back_when_there_is_no_variety() {
        let c = vec![at(7, 9), at(7, 10), at(7, 11), at(7, 12)];
        let got = spread(&c, &jiff::tz::TimeZone::UTC, 3);
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].slot_id, c[0].slot_id, "soonest first");
        let mut ids: Vec<_> = got.iter().map(|s| s.slot_id).collect();
        ids.dedup();
        assert_eq!(ids.len(), 3, "no slot twice");
    }

    #[test]
    fn test_spread_with_fewer_candidates_than_asked() {
        assert!(spread(&[], &jiff::tz::TimeZone::UTC, 3).is_empty());
        assert_eq!(spread(&[at(7, 9)], &jiff::tz::TimeZone::UTC, 3).len(), 1);
    }

    #[test]
    fn test_day_and_part_use_the_clinic_zone_not_utc() {
        // 08:00 UTC is morning in London in January, but 03:00 in New York, still night = morning bucket;
        // 18:00 UTC is evening in London and 13:00 (afternoon) in New York.
        let s = at(7, 18);
        assert_eq!(
            part_of_day(
                s.starts_at,
                &crate::time::zone(crate::config::env::EXAMPLE_TIME_ZONE).unwrap()
            ),
            2
        );
        assert_eq!(
            part_of_day(s.starts_at, &crate::time::zone("America/New_York").unwrap()),
            1
        );
        let m = at(7, 8);
        assert_eq!(
            part_of_day(
                m.starts_at,
                &crate::time::zone(crate::config::env::EXAMPLE_TIME_ZONE).unwrap()
            ),
            0
        );
    }
}
