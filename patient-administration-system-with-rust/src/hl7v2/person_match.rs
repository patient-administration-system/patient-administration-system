//! Which person an HL7 v2 message is about (FR-257).
//!
//! A hospital number is only unique for whoever issued it: two organisations can both have a patient `12345`. So a
//! person is found by the number **and** its issuer (PID-3.4, MRG-1.4), and the date of birth (PID-7) must not
//! disagree. When the record and the message cannot be compared, the match is made only if the dates of birth are
//! both known and equal. When it still cannot be told, the message is refused for a person to look at: a message put
//! on the wrong record, or a wrong merge, is worse than one that waits.

use serde_json::Value;
use uuid::Uuid;

use crate::hl7v2::escape::unescape_value;
use crate::identifiers::names_nothing;
use crate::upstream::Person;
use crate::{Error, Result};

/// An identifier as a message gives it: the first repetition of a CX field (PID-3, MRG-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageId {
    pub value: String,
    /// The issuer's name (the first part of component 4).
    pub issuer: Option<String>,
    /// The issuer's OID (the second part of component 4).
    pub issuer_oid: Option<String>,
}

impl MessageId {
    /// Read a raw CX field. `None` when it holds no value, or a word such as `UNKNOWN` in place of one: several people
    /// are sent with that, and the first of them would be taken for all.
    pub fn read(raw: &str) -> Option<Self> {
        let text = |s: Option<&str>| {
            s.map(|s| unescape_value(s.trim()))
                .filter(|s| !s.is_empty() && s != "\"\"")
        };
        // RCA-DECL-1: `split` always gives a first part, so the fallback is never used.
        let mut parts = raw.split('~').next().unwrap_or("").split('^');
        let value = text(parts.next()).filter(|v| !names_nothing(v))?;
        let mut authority = parts.nth(2).unwrap_or("").split('&');
        Some(Self {
            value,
            issuer: text(authority.next()),
            issuer_oid: text(authority.next()),
        })
    }
}

/// How two statements about the same thing compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compared {
    Same,
    Different,
    /// One side does not say, or they say it in ways that cannot be compared.
    Unsaid,
}

fn compare(a: Option<&str>, b: Option<&str>) -> Compared {
    match (a, b) {
        // A URI path can be case-sensitive. Issuer names remain case-insensitive.
        (Some(a), Some(b)) if a == b || (!a.contains(':') && a.eq_ignore_ascii_case(b)) => {
            Compared::Same
        }
        (Some(_), Some(_)) => Compared::Different,
        _ => Compared::Unsaid,
    }
}

/// Whether a stored identifier was issued by the message's issuer. OIDs are compared first, then names. If neither
/// side names an issuer at all, there is only one to mean.
fn issuer_of(stored: &Value, id: &MessageId) -> Compared {
    let field = |k: &str| {
        stored
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let name = field("assigner");
    let system = field("system");
    let oid = system.and_then(|s| s.strip_prefix("urn:oid:"));
    match compare(id.issuer_oid.as_deref(), oid) {
        Compared::Unsaid => {}
        decided => return decided,
    }
    match compare(id.issuer.as_deref(), name) {
        Compared::Unsaid => {}
        decided => return decided,
    }
    // A URI identifies a namespace even without an OID or assigner. A bare
    // number cannot claim it. A plain system code may only be a type (MRN).
    let uri = system.filter(|s| s.contains(':'));
    if uri.is_some() && id.issuer.as_deref().is_some_and(|s| s.contains(':')) {
        return compare(id.issuer.as_deref(), uri);
    }
    if id.issuer.is_some() && compare(id.issuer.as_deref(), system) == Compared::Same {
        return Compared::Same;
    }
    if id.issuer.is_none() && id.issuer_oid.is_none() && name.is_none() && uri.is_none() {
        Compared::Same
    } else {
        Compared::Unsaid
    }
}

/// Whether a stored identifier has the message's number and no other issuer than the message's.
pub fn could_be_issued_by(stored: &Value, id: &MessageId) -> bool {
    stored.get("value").and_then(Value::as_str) == Some(id.value.as_str())
        && issuer_of(stored, id) != Compared::Different
}

/// The person among `candidates` whom the message's identifier means, or `None` when it is none of them.
///
/// # Errors
/// `Conflict` when a person must decide: the number and issuer agree but the date of birth does not, more than one
/// record fits, or a record with that number does not say enough to tell.
pub fn find(
    id: &MessageId,
    birth_date: Option<&str>,
    candidates: &[Person],
) -> Result<Option<Uuid>> {
    let mut same = Vec::new();
    let mut unsaid = Vec::new();
    for p in candidates {
        let Some(list) = p.data.get("identifiers").and_then(Value::as_array) else {
            continue;
        };
        let issuers: Vec<Compared> = list
            .iter()
            .filter(|i| i.get("value").and_then(Value::as_str) == Some(id.value.as_str()))
            .map(|i| issuer_of(i, id))
            .collect();
        let born = compare(
            birth_date,
            p.data
                .get("birth_date")
                .and_then(Value::as_str)
                // A date may come with a time after it.
                .map(|d| d.get(..10).unwrap_or(d)),
        );
        if issuers.contains(&Compared::Same) {
            same.push((p.id, born));
        } else if issuers.contains(&Compared::Unsaid) {
            unsaid.push((p.id, born));
        }
    }
    match same[..] {
        [(_, Compared::Different)] => {
            return Err(Error::conflict(
                "identifier held by a person with another date of birth",
            ));
        }
        [(found, _)] => return Ok(Some(found)),
        [] => {}
        _ => {
            return Err(Error::conflict("more than one person has this identifier"));
        }
    }
    let born_alike: Vec<Uuid> = unsaid
        .iter()
        .filter(|(_, born)| *born == Compared::Same)
        .map(|(found, _)| *found)
        .collect();
    match born_alike[..] {
        [found] => Ok(Some(found)),
        // Every record with that number and no known issuer was born on another day: none of them is this person.
        [] if unsaid.iter().all(|(_, born)| *born == Compared::Different) => Ok(None),
        _ => Err(Error::conflict(
            "cannot tell if the person with this identifier is the same one",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BORN: &str = "1980-01-15";

    fn id(raw: &str) -> MessageId {
        MessageId::read(raw).unwrap()
    }

    fn person(n: u128, born: Option<&str>, identifiers: Value) -> Person {
        let mut data = serde_json::Map::new();
        data.insert("identifiers".into(), identifiers);
        if let Some(b) = born {
            data.insert("birth_date".into(), json!(b));
        }
        Person {
            id: Uuid::from_u128(n),
            data,
        }
    }

    fn found(raw: &str, born: Option<&str>, people: &[Person]) -> Option<u128> {
        find(&id(raw), born, people).unwrap().map(|u| u.as_u128())
    }

    fn refused(raw: &str, born: Option<&str>, people: &[Person]) -> bool {
        matches!(find(&id(raw), born, people), Err(Error::Conflict(_)))
    }

    #[test]
    fn an_identifier_is_read_with_its_issuer() {
        assert_eq!(
            id(" 123 ^^^HOSP&2.16.1&ISO^MR~999^^^OTHER"),
            MessageId {
                value: "123".into(),
                issuer: Some("HOSP".into()),
                issuer_oid: Some("2.16.1".into()),
            }
        );
        assert_eq!(id("123^^^&2.16.1&ISO").issuer, None);
        assert_eq!(id("123").issuer, None);
        assert_eq!(id("A\\T\\B^^^X").value, "A&B");
        assert_eq!(MessageId::read("^^^HOSP"), None);
        assert_eq!(MessageId::read(""), None);
        assert_eq!(MessageId::read("\"\"^^^HOSP"), None, "HL7's explicit null");
        assert_eq!(MessageId::read("UNKNOWN^^^HOSP"), None, "nobody's number");
        assert_eq!(MessageId::read("0000^^^HOSP"), None, "nobody's number");
    }

    #[test]
    fn the_same_number_from_two_issuers_is_two_people() {
        let people = [
            person(
                1,
                Some(BORN),
                json!([{ "value": "123", "assigner": "NORTH" }]),
            ),
            person(
                2,
                Some(BORN),
                json!([{ "value": "123", "assigner": "SOUTH" }]),
            ),
        ];
        assert_eq!(found("123^^^SOUTH", Some(BORN), &people), Some(2));
        assert_eq!(found("123^^^north", None, &people), Some(1));
        // A third issuer's 123 is nobody here, even with the same date of birth.
        assert_eq!(found("123^^^EAST", Some(BORN), &people), None);
        assert_eq!(found("124^^^NORTH", Some(BORN), &people), None);
    }

    #[test]
    fn an_oid_decides_before_a_name() {
        let people = [person(
            1,
            None,
            json!([{ "value": "123", "system": "urn:oid:2.16.1", "assigner": "HOSP" }]),
        )];
        assert_eq!(found("123^^^&2.16.1&ISO", None, &people), Some(1));
        assert_eq!(found("123^^^RENAMED&2.16.1&ISO", None, &people), Some(1));
        assert_eq!(found("123^^^HOSP&2.16.2&ISO", None, &people), None);
    }

    #[test]
    fn another_date_of_birth_is_refused_and_not_guessed() {
        let people = [person(
            1,
            Some(BORN),
            json!([{ "value": "123", "assigner": "HOSP" }]),
        )];
        assert!(refused("123^^^HOSP", Some("1980-01-16"), &people));
        assert_eq!(found("123^^^HOSP", Some(BORN), &people), Some(1));
    }

    #[test]
    fn a_record_that_names_no_issuer_is_matched_only_on_an_equal_date_of_birth() {
        let unnamed = json!([{ "value": "123", "type": "MRN" }]);
        let people = [person(1, Some(BORN), unnamed.clone())];
        assert_eq!(found("123^^^HOSP", Some(BORN), &people), Some(1));
        assert_eq!(found("123^^^HOSP", Some("1990-01-01"), &people), None);
        assert!(refused("123^^^HOSP", None, &people));
        assert!(refused(
            "123^^^HOSP",
            Some(BORN),
            &[person(1, None, unnamed.clone())]
        ));
        // An address or a type code as the system is not an issuer that can be compared with a name.
        let web = json!([{ "value": "123", "system": "https://hospital.example/mrn" }]);
        assert!(refused("123^^^HOSP", None, &[person(1, Some(BORN), web)]));
        // Nor is a named record the one meant by a message that names nobody.
        let named = json!([{ "value": "123", "assigner": "HOSP" }]);
        assert!(refused("123", None, &[person(1, Some(BORN), named)]));
        // Where nobody names an issuer there is only one, as in a single hospital.
        assert_eq!(found("123", None, &people), Some(1));
    }

    #[test]
    fn a_system_uri_needs_an_issuer_or_corroborating_birth_date() {
        for system in [
            "https://hospital.example/MRN",
            "urn:example:MRN",
            "urn:oid:1.2.3",
        ] {
            let people = [person(
                1,
                Some(BORN),
                json!([{"value":"123", "system":system}]),
            )];
            assert!(refused("123", None, &people));
            assert_eq!(found("123", Some(BORN), &people), Some(1));
            assert_eq!(found(&format!("123^^^{system}"), None, &people), Some(1));
            assert_eq!(
                found("123^^^https://hospital.example/mrn", Some(BORN), &people),
                None
            );
        }
        let local = [person(1, None, json!([{"value":"123", "system":"MRN"}]))];
        assert_eq!(found("123", None, &local), Some(1));
    }

    #[test]
    fn a_system_that_is_the_issuers_name_names_it_and_another_text_decides_nothing() {
        let people = [person(
            1,
            None,
            json!([{ "value": "123", "system": "HOSP" }]),
        )];
        assert_eq!(found("123^^^HOSP", Some(BORN), &people), Some(1));
        assert!(refused("123^^^OTHER", Some(BORN), &people));
    }

    #[test]
    fn each_refusal_fits_whole_in_an_acknowledgement() {
        let named = json!([{ "value": "123", "assigner": "HOSP" }]);
        let one = [person(1, Some(BORN), named.clone())];
        let two = [one[0].clone(), person(2, Some(BORN), named)];
        for (raw, born, people) in [
            ("123^^^HOSP", Some("1980-01-16"), &one[..]),
            ("123^^^HOSP", Some(BORN), &two[..]),
            ("123", None, &one[..]),
        ] {
            let text = find(&id(raw), born, people).unwrap_err().client_message();
            assert!(text.len() <= crate::hl7v2::ack::MSA3_MAX, "{text}");
            assert!(!text.contains("123") && !text.contains("1980"), "{text}");
        }
    }

    #[test]
    fn two_records_that_both_fit_are_refused() {
        let named = json!([{ "value": "123", "assigner": "HOSP" }]);
        let two = [
            person(1, Some(BORN), named.clone()),
            person(2, Some(BORN), named),
        ];
        assert!(refused("123^^^HOSP", Some(BORN), &two));
        let unnamed = json!([{ "value": "123" }]);
        let two = [
            person(1, Some(BORN), unnamed.clone()),
            person(2, Some(BORN), unnamed),
        ];
        assert!(refused("123^^^HOSP", Some(BORN), &two));
    }

    #[test]
    fn a_stated_issuer_wins_over_a_record_that_does_not_say() {
        let people = [
            person(1, Some(BORN), json!([{ "value": "123" }])),
            person(
                2,
                Some(BORN),
                json!([{ "value": "9" }, { "value": "123", "assigner": "HOSP" }]),
            ),
            person(3, Some(BORN), json!("not a list")),
        ];
        assert_eq!(found("123^^^HOSP", Some(BORN), &people), Some(2));
        let timed = [person(
            1,
            Some("1980-01-15T00:00:00Z"),
            json!([{ "value": "123" }]),
        )];
        assert_eq!(found("123^^^HOSP", Some(BORN), &timed), Some(1));
    }
}
