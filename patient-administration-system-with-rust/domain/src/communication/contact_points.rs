//! Which of a person's contact points a message may go to (FR-250).
//!
//! The upstream person record lists contact points FHIR-style: each has a `system` (`phone`, `email`), a
//! `value`, and may have a `use` (`mobile`, `home`, `work`, `temp`, `old`), a `rank` (1 is preferred) and a
//! `period` it is valid for. Taking the first phone number on the list, as this service did, can send a
//! reminder to a number the record itself marks as no longer the patient's, and that number may now belong to
//! somebody else. So a contact point marked `old`, or outside its period, is never used; among the rest a
//! mobile number comes first for a text, then the lower rank, then the order of the list.

use jiff::civil::Date;
use serde_json::Value;

/// What kind of address is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A number a text-style message can go to (`system` of `phone` or `sms`).
    Phone,
    Email,
}

pub(super) fn text<'a>(cp: &'a Value, key: &str) -> Option<&'a str> {
    cp.get(key)?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Whether the contact point (or name, or address) is marked with this use. FHIR calls the field `use`; person-service's own record calls
/// it `use_type`. Either may say it.
pub fn marked(cp: &Value, wanted: &str) -> bool {
    ["use", "use_type"]
        .iter()
        .any(|key| text(cp, key).is_some_and(|u| u.eq_ignore_ascii_case(wanted)))
}

/// A FHIR date or date-time as a day. A year alone, or a year and month, is the first day it covers when
/// `start` and the last when not. `None` when it cannot be read.
fn day(s: &str, start: bool) -> Option<Date> {
    // A timestamp's local date can be a day away from the UTC date used for delivery.
    if s.contains('T') {
        return s.parse::<jiff::Timestamp>().ok().map(crate::time::utc_date);
    }
    fn digits(part: &str, width: usize) -> Option<&str> {
        (part.len() == width && part.bytes().all(|b| b.is_ascii_digit())).then_some(part)
    }
    let mut parts = s.splitn(3, '-');
    let year: i16 = digits(parts.next()?, 4)?.parse().ok()?;
    let month: Option<i8> = match parts.next() {
        Some(m) => Some(digits(m, 2)?.parse().ok()?),
        None => None,
    };
    let dom: Option<i8> = match parts.next() {
        Some(d) => Some(digits(d, 2)?.parse().ok()?),
        None => None,
    };
    match (month, dom) {
        (Some(m), Some(d)) => Date::new(year, m, d).ok(),
        (Some(m), None) => {
            let first = Date::new(year, m, 1).ok()?;
            Some(if start { first } else { first.last_of_month() })
        }
        (None, _) => Date::new(year, if start { 1 } else { 12 }, if start { 1 } else { 31 }).ok(),
    }
}

/// Whether the record lets this contact point be used on `today`. A period that cannot be read counts as
/// not usable: a message that is not sent can be followed up, one sent to a stranger cannot be taken back.
pub fn usable(cp: &Value, today: Date) -> bool {
    if marked(cp, "old") {
        return false;
    }
    let Some(period) = cp.get("period").filter(|p| !p.is_null()) else {
        return true;
    };
    let Some(period) = period.as_object() else {
        return false;
    };
    for (key, start) in [("start", true), ("end", false)] {
        let Some(raw) = period.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(d) = raw.as_str().and_then(|s| day(s.trim(), start)) else {
            return false;
        };
        if (start && d > today) || (!start && d < today) {
            return false;
        }
    }
    true
}

/// The address to use for `kind` on `today`, or `None` when the person has none the record allows.
pub fn choose(person: &Value, kind: Kind, today: Date) -> Option<String> {
    let list = person.get("telecom")?.as_array()?;
    let mut best: Option<((u8, u64, usize), &str)> = None;
    for (index, cp) in list.iter().enumerate() {
        let Some(system) = text(cp, "system") else {
            continue;
        };
        let wanted = match kind {
            Kind::Phone => {
                system.eq_ignore_ascii_case("phone") || system.eq_ignore_ascii_case("sms")
            }
            Kind::Email => system.eq_ignore_ascii_case("email"),
        };
        let Some(value) = text(cp, "value").filter(|_| wanted) else {
            continue;
        };
        if !usable(cp, today) {
            continue;
        }
        // A text goes to a mobile before a number of another use; an email has no such preference.
        let not_mobile = u8::from(kind == Kind::Phone && !marked(cp, "mobile"));
        // RCA-DECL-1: a contact point with no rank comes after every ranked one.
        let rank = cp.get("rank").and_then(Value::as_u64).unwrap_or(u64::MAX);
        let key = (not_mobile, rank, index);
        if best.is_none_or(|(k, _)| key < k) {
            best = Some((key, value));
        }
    }
    best.map(|(_, v)| v.to_string())
}

/// Today, as the day contact-point periods are compared with (UTC).
pub fn today() -> Date {
    crate::time::utc_date(jiff::Timestamp::now())
}

#[cfg(test)]
mod tests {
    use super::{Kind, choose, today};
    use jiff::civil::date;
    use serde_json::json;

    fn phone(telecom: serde_json::Value) -> Option<String> {
        choose(
            &json!({ "telecom": telecom }),
            Kind::Phone,
            date(2026, 12, 11),
        )
    }

    #[test]
    fn today_is_the_date_in_utc() {
        let clock = || crate::time::utc_date(jiff::Timestamp::now());
        let (before, answer, after) = (clock(), today(), clock());
        assert!(
            before <= answer && answer <= after,
            "{before} {answer} {after}"
        );
    }

    #[test]
    fn test_a_number_the_record_says_is_no_longer_the_patients_is_never_used() {
        // Marked old: skipped, even when it is first and the only one.
        assert_eq!(
            phone(json!([{ "system": "phone", "value": "111", "use": "old" }])),
            None
        );
        assert_eq!(
            phone(json!([
                { "system": "phone", "value": "111", "use": "OLD" },
                { "system": "phone", "value": "222" }
            ])),
            Some("222".into())
        );
        // Person-service's own name for the mark counts as well.
        assert_eq!(
            phone(json!([
                { "system": "phone", "value": "111", "use_type": "old" },
                { "system": "phone", "value": "222", "use_type": "home" },
                { "system": "phone", "value": "333", "use_type": "mobile" }
            ])),
            Some("333".into())
        );
        // Its period ended yesterday: skipped. Ends today: still good. Starts tomorrow: not yet.
        for (period, expect) in [
            (json!({ "end": "2026-12-10" }), None),
            (json!({ "end": "2026-12-11" }), Some("111")),
            (json!({ "end": "2026-12-10T23:59:59Z" }), None),
            (json!({ "start": "2026-12-12" }), None),
            (json!({ "start": "2026-12-11" }), Some("111")),
            (
                json!({ "start": "2020-01-01", "end": "2030-01-01" }),
                Some("111"),
            ),
            // A year, or a year and a month, covers the whole of it.
            (json!({ "end": "2026" }), Some("111")),
            (json!({ "end": "2025" }), None),
            (json!({ "end": "2026-11" }), None),
            (json!({ "end": "2026-12" }), Some("111")),
            (json!({ "start": "2027" }), None),
            // Nothing in it, or null: no limit.
            (json!({}), Some("111")),
            (json!({ "end": null }), Some("111")),
            // Unreadable: not used.
            (json!({ "end": "next week" }), None),
            (json!({ "end": 20261210 }), None),
            (json!({ "start": "2026-13-40" }), None),
        ] {
            assert_eq!(
                phone(json!([{ "system": "phone", "value": "111", "period": period.clone() }]))
                    .as_deref(),
                expect,
                "{period}"
            );
        }
    }

    #[test]
    fn a_malformed_period_never_makes_a_contact_current() {
        for period in [
            json!("unknown"),
            json!([]),
            json!(false),
            json!({"end": "2026-12-11extra"}),
            json!({"end": "2026-12-11Tinvalid"}),
            json!({"end": "2026T12:00:00Z"}),
            json!({"end": "2026-12-11T12:00:00"}),
            json!({"start": "2026-1"}),
            json!({"start": "2025-02-29"}),
        ] {
            assert_eq!(
                phone(json!([
                    {"system":"phone","use":"mobile","value":"111","period":period},
                    {"system":"phone","value":"222"}
                ]))
                .as_deref(),
                Some("222"),
                "{period}"
            );
        }
    }

    #[test]
    fn a_period_with_a_time_uses_the_date_in_utc() {
        for (endpoint, value, valid) in [
            ("start", "2026-12-11T23:30:00-03:00", false),
            ("start", "2026-12-12T00:30:00+05:30", true),
            ("end", "2026-12-11T00:30:00+05:30", false),
            ("end", "2026-12-10T23:30:00.123-03:00", true),
        ] {
            let cp = json!({"period":{(endpoint):value}});
            assert_eq!(super::usable(&cp, date(2026, 12, 11)), valid, "{cp}");
        }
    }

    #[test]
    fn test_a_mobile_comes_first_then_the_preferred_rank_then_the_order_of_the_list() {
        assert_eq!(
            phone(json!([
                { "system": "phone", "value": "home", "use": "home", "rank": 1 },
                { "system": "phone", "value": "mobile", "use": "mobile", "rank": 2 }
            ])),
            Some("mobile".into())
        );
        assert_eq!(
            phone(json!([
                { "system": "phone", "value": "second", "rank": 2 },
                { "system": "phone", "value": "unranked" },
                { "system": "phone", "value": "first", "rank": 1 }
            ])),
            Some("first".into())
        );
        // Nothing to tell them apart: the first on the list, as before.
        assert_eq!(
            phone(json!([
                { "system": "email", "value": "a@b.example" },
                { "system": "Phone", "value": " 555-1234 " },
                { "system": "sms", "value": "555-9999" }
            ])),
            Some("555-1234".into())
        );
        // No usable value at all.
        assert_eq!(
            phone(
                json!([{ "system": "phone", "value": "  " }, { "system": "phone" }, { "value": "1" }])
            ),
            None
        );
        assert_eq!(phone(json!("not a list")), None);
    }

    #[test]
    fn test_an_email_follows_the_same_rules_without_the_mobile_preference() {
        let email = |t: serde_json::Value| {
            choose(&json!({ "telecom": t }), Kind::Email, date(2026, 12, 11))
        };
        assert_eq!(
            email(json!([
                { "system": "email", "value": "old@x.example", "use": "old" },
                { "system": "email", "value": "ended@x.example", "period": { "end": "2024-01-01" } },
                { "system": "phone", "value": "555", "use": "mobile" },
                { "system": "email", "value": "work@x.example", "use": "work", "rank": 2 },
                { "system": "email", "value": "home@x.example", "use": "home", "rank": 1 }
            ])),
            Some("home@x.example".into())
        );
        assert_eq!(email(json!([{ "system": "phone", "value": "555" }])), None);
    }
}
