//! Which of a person's postal addresses to use, and its parts: for a letter, a ride, an HL7 message and the area a
//! report groups by (FR-85, FR-111).
//!
//! The record writes the street as `line1` and `line2` (person-service, and what the PAS makes from an HL7 message) or
//! FHIR-style as `line`. Reading only one of them leaves the street out without a word, so there is one reader. An
//! address marked `old`, or outside its `period`, is never used.

use jiff::civil::Date;
use serde_json::Value;

use super::contact_points::{marked, text, usable};

/// One address. A part the record does not give is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Postal {
    /// The whole address as one text, when the record has it ready.
    pub text: String,
    pub lines: Vec<String>,
    pub city: String,
    pub district: String,
    pub state: String,
    pub postal_code: String,
    pub country: String,
}

impl Postal {
    /// The parts of one address of the record.
    pub fn read(a: &Value) -> Self {
        let first = |keys: &[&str]| {
            keys.iter()
                .find_map(|k| text(a, k))
                .unwrap_or("")
                .to_string()
        };
        let mut lines: Vec<String> = match a.get("line") {
            Some(Value::Array(l)) => l
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .collect(),
            Some(Value::String(s)) => vec![s.trim().to_string()],
            _ => ["line1", "line2", "line3"]
                .iter()
                .filter_map(|k| text(a, k))
                .map(String::from)
                .collect(),
        };
        lines.retain(|l| !l.is_empty());
        Self {
            text: first(&["text"]),
            lines,
            city: first(&["city"]),
            district: first(&["district"]),
            state: first(&["state"]),
            postal_code: first(&["postal_code", "postalCode", "zip"]),
            country: first(&["country"]),
        }
    }

    /// Whether a letter or a driver could find the door. A town and a postcode alone are not enough.
    pub fn has_street(&self) -> bool {
        !self.text.is_empty() || !self.lines.is_empty()
    }

    /// The address on one line, ending with the country when the record has one: a letter to another country does not
    /// arrive without it.
    pub fn one_line(&self) -> String {
        if !self.text.is_empty() {
            // A country code may also be the last letters of a street name.
            if self.country.is_empty()
                || self
                    .text
                    .to_lowercase()
                    .strip_suffix(&self.country.to_lowercase())
                    .is_some_and(|prefix| {
                        prefix.is_empty()
                            || prefix.ends_with(|c: char| c.is_whitespace() || c == ',')
                    })
            {
                return self.text.clone();
            }
            return format!("{}, {}", self.text, self.country);
        }
        let mut parts: Vec<&str> = self.lines.iter().map(String::as_str).collect();
        parts.extend([
            self.city.as_str(),
            &self.district,
            &self.state,
            &self.postal_code,
            &self.country,
        ]);
        parts.retain(|p| !p.is_empty());
        parts.join(", ")
    }
}

/// The address to use on `today` from the record's `addresses` (a list, or one on its own): one with a street before
/// one without, then any other before a work or billing address, then the order of the list. `None` when there is none
/// the record allows.
pub fn choose(addresses: &Value, today: Date) -> Option<Postal> {
    let list = match addresses {
        Value::Array(l) => l.as_slice(),
        one => std::slice::from_ref(one),
    };
    list.iter()
        .filter(|a| usable(a, today))
        .map(|a| {
            let away = marked(a, "work") || marked(a, "billing");
            (away, Postal::read(a))
        })
        .filter(|(_, p)| *p != Postal::default())
        .min_by_key(|(away, p)| (!p.has_street(), *away))
        .map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pick(addresses: Value) -> Option<String> {
        choose(&addresses, jiff::civil::date(2026, 12, 23)).map(|p| p.one_line())
    }

    #[test]
    fn the_street_is_read_however_the_record_writes_it() {
        for a in [
            json!({ "line": ["9 New Street", " ", "Flat 2"], "city": "Leeds", "postalCode": "LS1" }),
            json!({ "line1": " 9 New Street", "line2": "Flat 2", "city": "Leeds", "postal_code": "LS1" }),
        ] {
            assert_eq!(
                pick(json!([a])).as_deref(),
                Some("9 New Street, Flat 2, Leeds, LS1")
            );
        }
        assert_eq!(
            pick(
                json!({ "line": "2 Low Rd", "city": "Springfield", "state": "IL", "zip": "62701" })
            )
            .as_deref(),
            Some("2 Low Rd, Springfield, IL, 62701")
        );
        assert_eq!(
            pick(json!([{ "text": " 1 High St, Leeds ", "city": "ignored" }])).as_deref(),
            Some("1 High St, Leeds")
        );
        assert_eq!(
            pick(json!({ "line1": "12 rue Haute", "city": "Lyon", "postal_code": "69001", "country": "FR" }))
                .as_deref(),
            Some("12 rue Haute, Lyon, 69001, FR"),
            "a letter abroad names the country"
        );
        for none in [
            json!([]),
            json!([{}]),
            json!("text"),
            json!(5),
            json!([{ "text": " ", "line": [" "] }]),
        ] {
            assert_eq!(pick(none), None);
        }
    }

    #[test]
    fn a_preformatted_address_keeps_the_country_once() {
        for (text, country, expected) in [
            ("12 rue Haute, Lyon", "FR", "12 rue Haute, Lyon, FR"),
            ("12 rue Haute, Lyon, fr", "FR", "12 rue Haute, Lyon, fr"),
            ("12 rue Haute, Lyon FR", "FR", "12 rue Haute, Lyon FR"),
            ("東京都千代田区", "日本", "東京都千代田区, 日本"),
            (
                "Rua Sul, Porto Alegre, Brasil",
                "Brasil",
                "Rua Sul, Porto Alegre, Brasil",
            ),
            ("1 Main", "IN", "1 Main, IN"),
        ] {
            assert_eq!(
                pick(json!({"text": text, "country": country})).as_deref(),
                Some(expected)
            );
        }
        assert_eq!(
            pick(json!([{"text":"old","period":"unreadable"},{"text":"current","country":"NZ"}]))
                .as_deref(),
            Some("current, NZ")
        );
    }

    #[test]
    fn an_old_address_is_never_used_and_home_comes_before_work() {
        let old = json!({ "line1": "1 Old Road", "use_type": "old" });
        let ended = json!({ "line1": "2 Past Lane", "period": { "end": "2025" } });
        let work = json!({ "line1": "3 Office Park", "use": "work" });
        let town = json!({ "city": "Leeds" });
        let home = json!({ "line1": "4 Home Street", "use_type": "home" });
        assert_eq!(pick(json!([old, ended])), None);
        assert_eq!(
            pick(json!([old, ended, work, town, home])).as_deref(),
            Some("4 Home Street")
        );
        assert_eq!(
            pick(json!([town, work])).as_deref(),
            Some("3 Office Park"),
            "a street before none"
        );
        let only = choose(&json!([town]), jiff::civil::date(2026, 12, 23)).unwrap();
        assert!(!only.has_street());
    }
}
