//! What an HL7 v2 update (A08, A31) changes on a person's record (FR-260).
//!
//! person-service replaces the whole record with what it is sent, and a PID says only part of it: one identifier,
//! one address, one telephone number. So the record is read first and only what the message gives is laid over it.
//! A field the message leaves empty, or sends as `""`, changes nothing.

use serde_json::{Map, Value};

use crate::communication::contact_points;
use crate::communication::names::{self, PersonName};
use crate::hl7v2::person_match::{MessageId, could_be_issued_by};
use crate::hl7v2::pid_translation::{names_of, pid_to_person_create};
use crate::hl7v2::{Segment, SegmentRead};
use crate::upstream::PersonCreate;

/// `current` with what the PID gives laid over it.
pub fn over(mut current: Map<String, Value>, pid: &Segment) -> PersonCreate {
    let mut given = pid_to_person_create(pid).fields;
    let names = names_of(pid, false);
    lay_names(&mut current, names.recorded, names.usual);
    if let Some(maiden) = names.maiden {
        change_list(&mut current, "additional_names", |held| {
            lay_maiden(held, maiden);
        });
    }
    if let Some(value) = given.remove("birth_date") {
        current.insert("birth_date".to_string(), value);
    }
    // "Unknown" is not a correction of a sex that is known.
    if let Some(sex) = given.remove("gender")
        && (sex != "unknown" || !current.contains_key("gender"))
    {
        current.insert("gender".to_string(), sex);
    }
    if let Some(address) = first_of(given.remove("addresses")) {
        change_list(&mut current, "addresses", |held| lay_address(held, address));
    }
    if let Some(phone) = first_of(given.remove("telecom")) {
        change_list(&mut current, "telecom", |held| lay_phone(held, phone));
    }
    if let (Some(id), Some(entry)) = (
        MessageId::read(&pid.raw(3)),
        first_of(given.remove("identifiers")),
    ) {
        change_list(&mut current, "identifiers", |held| {
            lay_identifier(held, &id, entry);
        });
    }
    PersonCreate { fields: current }
}

fn first_of(list: Option<Value>) -> Option<Value> {
    match list {
        Some(Value::Array(items)) => items.into_iter().next(),
        _ => None,
    }
}

/// Change the record's list under `key`, which starts empty when there is none.
fn change_list(record: &mut Map<String, Value>, key: &str, change: impl FnOnce(&mut Vec<Value>)) {
    let mut items = match record.remove(key) {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    change(&mut items);
    record.insert(key.to_string(), Value::Array(items));
}

/// The address takes the place of the home address, or of one that does not say what it is, and goes by its label. With
/// neither held it comes first, where letters go. Any others are kept (FR-293).
fn lay_address(held: &mut Vec<Value>, mut address: Value) {
    let today = contact_points::today();
    let unmarked = |a: &Value| {
        let label = |key: &str| a.get(key).is_some_and(|v| !v.is_null());
        !label("use") && !label("use_type")
    };
    let at = held
        .iter()
        .position(|a| contact_points::marked(a, "home") && contact_points::usable(a, today))
        .or_else(|| {
            held.iter()
                .position(|a| unmarked(a) && contact_points::usable(a, today))
        });
    let Some(old) = at.and_then(|at| held.get_mut(at)) else {
        held.insert(0, address);
        return;
    };
    for key in ["use", "use_type"] {
        if let (Some(label), Some(new)) = (old.get(key), address.as_object_mut()) {
            new.insert(key.to_string(), label.clone());
        }
    }
    *old = address;
}

/// One maiden name is held: the one the message gives, unless its family name is there already.
fn lay_maiden(held: &mut Vec<Value>, maiden: Value) {
    let family = |n: &Value| {
        let family = n.get("family").and_then(Value::as_str);
        family.map(|f| f.trim().to_lowercase())
    };
    let is_maiden = |n: &Value| contact_points::marked(n, "maiden");
    if held
        .iter()
        .any(|n| is_maiden(n) && family(n) == family(&maiden))
    {
        return;
    }
    held.retain(|n| !is_maiden(n));
    held.push(maiden);
}

/// Whether `sent` is some of the given names held and not all: the first without the middle ones, a middle name alone, an
/// initial in place of a name, or the name the person goes by. In some regions people give their middle name, so a sender may know them only by that.
fn says_less(sent: &PersonName, held: &PersonName) -> bool {
    let words = |n: &PersonName| -> Vec<String> {
        [&n.given, &n.middle]
            .into_iter()
            .flat_map(|part| part.split_whitespace())
            .map(|w| w.trim_end_matches('.').to_lowercase())
            .collect()
    };
    let (some, mut left) = (words(sent), words(held));
    let goes_by = held.goes_by.as_ref().map(|n| n.given.to_lowercase());
    if !left.is_empty() && goes_by.is_some_and(|n| n == some.join(" ")) {
        return true;
    }
    // Each name sent stands for one held: the whole names first, so that an initial takes one that is left.
    let mut take = |fits: &dyn Fn(&str) -> bool| {
        let at = left.iter().position(|h| fits(h));
        at.map(|at| left.remove(at)).is_some()
    };
    let (whole, other): (Vec<_>, Vec<_>) = some.iter().partition(|w| take(&|h| h == w.as_str()));
    let initials = other
        .iter()
        .all(|w| w.chars().count() == 1 && take(&|h| h.starts_with(w.as_str())));
    initials && (!other.is_empty() || whole.len() < words(held).len())
}

/// The name the person is recorded under, and the one they go by (FR-283). A sender that holds only some of the given
/// names does not take away the others, nor one that does not say what they are called take that away. A part the message
/// does not give, such as a title, is kept (FR-293). Other names are kept.
fn lay_names(
    record: &mut Map<String, Value>,
    mut name: Map<String, Value>,
    said_usual: Option<Value>,
) {
    let today = contact_points::today();
    let before = names::read(record, today);
    let mut usual = said_usual
        .clone()
        .or_else(|| names::usual(record, today).cloned());
    if !name.is_empty() {
        let after = names::read(
            &Map::from_iter([("name".to_string(), Value::Object(name.clone()))]),
            today,
        );
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        let less = says_less(&after, &before);
        // Only a new family name is news then, and it goes with the given names held.
        let nothing_new = less && (after.family.is_empty() || same(&after.family, &before.family));
        if nothing_new {
            name.retain(|part, _| part == "prefix" || part == "suffix");
        } else {
            if less {
                name.insert("given".to_string(), names::all_given(record, today).into());
            }
            // A name whose family changes does so in the one they go by too, unless the message gave that one.
            if said_usual.is_none()
                && let Some(held) = usual.as_mut().and_then(Value::as_object_mut)
                && !after.family.is_empty()
                && held.get("family").and_then(Value::as_str).map(str::trim) == Some(&before.family)
            {
                held.insert("family".to_string(), Value::String(after.family.clone()));
            }
        }
        // RCA-DECL-1: with no name held in parts there is nothing to keep, and the message's is the whole of it.
        let mut kept = names::main(record, today)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or(Map::new());
        if name
            .iter()
            .any(|(part, value)| kept.get(part) != Some(value))
        {
            // The name as one piece of text was made from the parts as they were.
            kept.remove("text");
            kept.extend(name);
            record.insert("name".to_string(), Value::Object(kept));
        }
    }
    if let Some(usual) = usual {
        change_list(record, "additional_names", |held| {
            held.retain(|n| {
                !(contact_points::marked(n, "usual") && contact_points::usable(n, today))
            });
            held.push(usual);
        });
    }
}

/// PID-13 is the home telephone. It takes the place of the home number, or of one that does not say what it is, and
/// never of a mobile or work number or an email address, which reminders may depend on. A number the message itself calls
/// mobile or work is not the home number, so it is added (FR-280).
fn lay_phone(items: &mut Vec<Value>, phone: Value) {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    if items.iter().any(|i| {
        text(i, "system") == text(&phone, "system") && text(i, "value") == text(&phone, "value")
    }) {
        return;
    }
    let home = items.iter_mut().find(|i| {
        text(i, "system").as_deref() == Some("phone")
            && text(i, "use")
                .or_else(|| text(i, "use_type"))
                .is_none_or(|u| u.eq_ignore_ascii_case("home"))
    });
    match home.and_then(Value::as_object_mut) {
        Some(held) if phone.get("use").is_none() => {
            if let Some(value) = phone.get("value") {
                held.insert("value".to_string(), value.clone());
            }
        }
        _ => items.push(phone),
    }
}

/// Every identifier already held is kept. The message's is added when it is new, and gives its issuer to one held
/// without (the two are the same: the person was found by it).
fn lay_identifier(items: &mut Vec<Value>, id: &MessageId, entry: Value) {
    let Some(held) = items
        .iter_mut()
        .find(|i| could_be_issued_by(i, id))
        .and_then(Value::as_object_mut)
    else {
        items.push(entry);
        return;
    };
    for key in ["assigner", "system"] {
        if let Some(value) = entry.get(key)
            && !held.contains_key(key)
        {
            held.insert(key.to_string(), value.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hl7v2::parse_message;
    use serde_json::json;

    fn lay(current: Value, pid: &str) -> Value {
        let m = parse_message(&format!(
            "MSH|^~\\&|A|B|C|D|20261218||ADT^A08|1|P|2.5\r{pid}\r"
        ))
        .unwrap();
        let Value::Object(current) = current else {
            panic!("a record is an object")
        };
        Value::Object(over(current, m.segment("PID").unwrap()).fields)
    }

    #[test]
    fn what_the_message_does_not_say_is_kept() {
        let held = json!({
            "name": { "text": "Ada Byron", "family": "Byron" },
            "birth_date": "1815-12-10",
            "gender": "female",
            "marital_status": "M",
            "identifiers": [
                { "system": "https://fhir.nhs.uk/Id/nhs-number", "value": "9434765919" },
                { "value": "123", "assigner": "HOSP" }
            ],
            "addresses": [{ "line1": "1 Old Road" }, { "use": "temp", "line1": "2 Spa Street" }],
            "telecom": [
                { "system": "phone", "use": "mobile", "value": "07700900001" },
                { "system": "email", "value": "ada@example.org" },
                { "system": "phone", "use": "home", "value": "02920000001" }
            ]
        });
        let after = lay(
            held.clone(),
            "PID|1||123^^^HOSP||Lovelace^Ada||||||3 New Lane^^Cardiff||02920000002",
        );
        assert_eq!(
            after["name"],
            json!({ "family": "Lovelace", "given": ["Ada"] })
        );
        assert_eq!(
            after["addresses"][0],
            json!({ "line1": "3 New Lane", "city": "Cardiff" })
        );
        assert_eq!(after["addresses"][1], held["addresses"][1]);
        assert_eq!(
            after["telecom"][0], held["telecom"][0],
            "the mobile number stays"
        );
        assert_eq!(after["telecom"][1], held["telecom"][1]);
        assert_eq!(
            after["telecom"][2],
            json!({ "system": "phone", "use": "home", "value": "02920000002" })
        );
        for key in ["identifiers", "birth_date", "gender", "marital_status"] {
            assert_eq!(after[key], held[key], "{key}");
        }
        // A message that says nothing but who it is about changes nothing; nor does HL7's empty quotes.
        assert_eq!(lay(held.clone(), "PID|1||123^^^HOSP"), held);
        let quotes = r#"PID|1||123^^^HOSP||""||""|""|||""||"""#;
        assert_eq!(lay(held.clone(), quotes), held);
        assert_eq!(lay(held.clone(), "PID|1||123^^^HOSP|||||U"), held);
    }

    /// FND-152: letters go to the first address, so one that is bad, old, temporary or an office must not become it.
    #[test]
    fn only_an_address_where_they_live_takes_the_place_of_the_one_held() {
        let held = json!({ "addresses": [
            { "use": "home", "line1": "1 High Street", "city": "Cardiff" },
            { "use": "temp", "line1": "2 Spa Street" }
        ] });
        let pid = |address: &str| format!("PID|1||7^^^NORTH||||||||{address}");
        for kind in ["BA", "BDL", "N", "O", "C", "F", "RH", "B"] {
            let after = lay(held.clone(), &pid(&format!("9 Wrong Road^^Town^^^^{kind}")));
            assert_eq!(after["addresses"], held["addresses"], "{kind}");
        }
        // Its last day has gone by.
        let ended = "9 Old Road^^Town^^^^H^^^^^^^20200101";
        assert_eq!(
            lay(held.clone(), &pid(ended))["addresses"],
            held["addresses"]
        );
        for (sent, why) in [
            ("3 New Lane^^Cardiff^^^^H", "home"),
            ("3 New Lane^^Cardiff^^^^P", "permanent"),
            ("3 New Lane^^Cardiff^^^^M", "mailing"),
            ("3 New Lane^^Cardiff", "unmarked"),
            (
                "9 Wrong Road^^Town^^^^BA~3 New Lane^^Cardiff",
                "after a bad one",
            ),
            (
                "3 New Lane^^Cardiff^^^^H^^^^^^^29991231",
                "its last day is to come",
            ),
        ] {
            let after = lay(held.clone(), &pid(sent));
            assert_eq!(
                after["addresses"][0],
                json!({ "use": "home", "line1": "3 New Lane", "city": "Cardiff" }),
                "{why}"
            );
            assert_eq!(after["addresses"][1], held["addresses"][1], "{why}");
        }
        // The home address is replaced where it is, and one marked old stays as history behind the new one.
        let after = lay(
            json!({ "addresses": [{ "use": "temp", "line1": "2 Spa Street" }, { "use": "home", "line1": "1 High Street" }] }),
            &pid("3 New Lane"),
        );
        assert_eq!(
            after["addresses"][1],
            json!({ "use": "home", "line1": "3 New Lane" })
        );
        let after = lay(
            json!({ "addresses": [{ "use": "old", "line1": "1 High Street" }] }),
            &pid("3 New Lane"),
        );
        assert_eq!(
            after["addresses"],
            json!([{ "line1": "3 New Lane" }, { "use": "old", "line1": "1 High Street" }])
        );
    }

    /// FND-153: the message says nothing of the title, and a maiden or customary name is not the current one.
    #[test]
    fn a_new_name_keeps_the_parts_it_does_not_give() {
        let held = json!({
            "name": { "use_type": "official", "family": "Smith", "given": ["Ann"], "prefix": ["Dr"], "suffix": ["OBE"], "text": "Dr Ann Smith OBE" },
        });
        let after = lay(held.clone(), "PID|1||7^^^NORTH||Jones^Ann");
        assert_eq!(
            after["name"],
            json!({ "use_type": "official", "family": "Jones", "given": ["Ann"], "prefix": ["Dr"], "suffix": ["OBE"] })
        );
        // A title it does give is taken, also when nothing else is new.
        let after = lay(held.clone(), "PID|1||7^^^NORTH||Smith^Ann^^^Prof");
        assert_eq!(after["name"]["prefix"], json!(["Prof"]));
        assert_eq!(after["name"]["suffix"], json!(["OBE"]));
    }

    #[test]
    fn a_maiden_or_customary_name_does_not_become_the_current_one() {
        let held = json!({ "name": { "family": "Doe", "given": ["Jane"] } });
        for sent in ["Roe^Jane^^^^^M~Doe^Jane", "Roe^Jane^^^^^M"] {
            let after = lay(held.clone(), &format!("PID|1||7^^^NORTH||{sent}"));
            assert_eq!(after["name"], held["name"], "{sent}");
            assert_eq!(
                after["additional_names"],
                json!([{ "use_type": "maiden", "family": "Roe", "given": ["Jane"] }]),
                "{sent}"
            );
            // Sent again, it is there once.
            let again = lay(after.clone(), &format!("PID|1||7^^^NORTH||{sent}"));
            assert_eq!(again, after, "{sent}");
        }
        for sent in ["Roe^Janie^^^^^D~Doe^Jane", "Roe^Janie^^^^^D"] {
            let after = lay(held.clone(), &format!("PID|1||7^^^NORTH||{sent}"));
            assert_eq!(after["name"], held["name"], "{sent}");
            assert_eq!(
                after["additional_names"][0]["given"],
                json!(["Janie"]),
                "{sent}"
            );
        }
        // An alias, a nickname or a partner's name says nothing of the name they are recorded under.
        for kind in ["A", "N", "P", "S"] {
            let after = lay(held.clone(), &format!("PID|1||7^^^NORTH||Zed^Q^^^^^{kind}"));
            assert_eq!(after["name"], held["name"], "{kind}");
            assert!(after.get("additional_names").is_none(), "{kind}");
        }
    }

    #[test]
    fn a_known_sex_corrects_the_record_and_an_unknown_one_only_fills_a_gap() {
        for (held, sent, after) in [
            (json!({ "gender": "male" }), "F", "female"),
            (json!({ "gender": "male" }), "U", "male"),
            (json!({}), "U", "unknown"),
        ] {
            let pid = format!("PID|1||7^^^NORTH|||||{sent}");
            assert_eq!(lay(held.clone(), &pid)["gender"], after, "{held} {sent}");
        }
    }

    #[test]
    fn a_number_already_held_as_a_mobile_is_not_added_again() {
        let held = json!([{ "system": "phone", "use": "mobile", "value": "5" }]);
        let after = lay(
            json!({ "telecom": held.clone() }),
            "PID|1||7^^^NORTH||||||||||5",
        );
        assert_eq!(after["telecom"], held);
    }

    /// FR-280: a number the message calls a mobile is not the home number.
    #[test]
    fn a_mobile_or_work_number_in_the_message_does_not_take_the_place_of_the_home_number() {
        let held = json!([{ "system": "phone", "use": "home", "value": "1" }]);
        for (field, kind) in [("2^PRN^CP", "mobile"), ("2^WPN^PH", "work")] {
            let after = lay(
                json!({ "telecom": held.clone() }),
                &format!("PID|1||7^^^NORTH||||||||||{field}"),
            );
            assert_eq!(after["telecom"][0], held[0], "{field}");
            assert_eq!(
                after["telecom"][1],
                json!({ "system": "phone", "use": kind, "value": "2" })
            );
        }
    }

    /// person-service writes the use of a number as `use_type`; the PAS writes `use`.
    #[test]
    fn a_labelled_number_is_kept_however_the_label_is_written() {
        for (label, stays) in [("use", true), ("use_type", true), ("note", false)] {
            let held = json!({ "telecom": [{ "system": "phone", label: "Mobile", "value": "1" }] });
            let after = lay(held.clone(), "PID|1||7^^^NORTH||||||||||2");
            let numbers = after["telecom"].as_array().unwrap();
            assert_eq!(numbers[0] == held["telecom"][0], stays, "{label}");
            assert_eq!(numbers.len(), if stays { 2 } else { 1 }, "{label}");
        }
    }

    #[test]
    fn a_new_identifier_or_number_is_added_and_a_held_one_learns_its_issuer() {
        let after = lay(
            json!({ "identifiers": [{ "value": "123" }, { "value": "123", "assigner": "SOUTH" }],
                    "telecom": [{ "system": "phone", "use": "work", "value": "1" }] }),
            "PID|1||123^^^NORTH&2.16.1&ISO||||19900115|F|||||2",
        );
        assert_eq!(
            after["identifiers"],
            json!([
                { "value": "123", "assigner": "NORTH", "system": "urn:oid:2.16.1" },
                { "value": "123", "assigner": "SOUTH" }
            ])
        );
        assert_eq!(after["telecom"].as_array().unwrap().len(), 2);
        assert_eq!(
            (&after["birth_date"], &after["gender"]),
            (&json!("1990-01-15"), &json!("female"))
        );
        // Nothing held, or something that is not a list: the message's is what there is.
        let fresh = lay(
            json!({ "telecom": "none" }),
            "PID|1||7^^^NORTH||||||||1 Road||5",
        );
        assert_eq!(fresh["identifiers"].as_array().unwrap().len(), 1);
        assert_eq!(fresh["addresses"], json!([{ "line1": "1 Road" }]));
        assert_eq!(
            fresh["telecom"],
            json!([{ "system": "phone", "value": "5" }])
        );
        // The number already held is not added again.
        assert_eq!(lay(fresh.clone(), "PID|1||7^^^NORTH||||||||||5"), fresh);
    }

    /// FR-283, FR-260: many senders hold no middle name, and most do not say what a person is called.
    /// Some of the names held say nothing against the others: a person who goes by a middle name may give only that.
    #[test]
    fn a_message_with_some_of_the_given_names_takes_none_of_the_others_away() {
        let held = json!({
            "identifiers": [{ "value": "123" }],
            "name": { "use_type": "official", "family": "Smith", "given": ["James", "Robert", "Lee"] },
            "additional_names": [{ "use_type": "usual", "family": "Smith", "given": ["Bob"] }]
        });
        for some in [
            "SMITH^ROBERT",
            "Smith^James",
            "Smith^James^Lee",
            "Smith^Bob",
            "Smith",
        ] {
            assert_eq!(
                lay(held.clone(), &format!("PID|1||123||{some}")),
                held,
                "{some}"
            );
        }
        // An initial is less than the name it stands for, with a full stop or without, in either component.
        for some in [
            "Smith^James^R",
            "Smith^James^R.",
            "Smith^James^R L",
            "Smith^J^Robert Lee",
            "Smith^J. R.",
            "SMITH^R",
        ] {
            assert_eq!(
                lay(held.clone(), &format!("PID|1||123||{some}")),
                held,
                "{some}"
            );
        }
        // A new family name is taken, with every given name held.
        for some in ["Jones^Robert", "Jones^Bob", "Jones", "Jones^James^R"] {
            let after = lay(held.clone(), &format!("PID|1||123||{some}"));
            assert_eq!(after["name"]["family"], "Jones", "{some}");
            assert_eq!(
                after["name"]["given"],
                json!(["James", "Robert", "Lee"]),
                "{some}"
            );
        }
        // A name that is not on the record is a correction, and so is another order.
        for (given, all) in [
            ("John", json!(["John"])),
            ("James^Mary", json!(["James", "Mary"])),
            ("Robert^James Lee", json!(["Robert", "James Lee"])),
            // An initial that stands for none of them, or for one that is there already.
            ("James^M", json!(["James", "M"])),
            ("James^J", json!(["James", "J"])),
            // More than an initial is a name.
            ("James^Rob", json!(["James", "Rob"])),
        ] {
            let after = lay(held.clone(), &format!("PID|1||123||Smith^{given}"));
            assert_eq!(after["name"]["given"], all, "{given}");
        }
    }

    /// The other way round it says more, and is taken.
    #[test]
    fn a_whole_name_takes_the_place_of_an_initial() {
        let held = json!({ "name": { "family": "Smith", "given": ["James", "R"] } });
        let after = lay(held, "PID|1||123||Smith^James^Robert");
        assert_eq!(after["name"]["given"], json!(["James", "Robert"]));
    }

    #[test]
    fn a_sender_that_does_not_hold_the_middle_name_does_not_take_it_away() {
        let held = json!({
            "identifiers": [{ "value": "123" }],
            "name": { "use_type": "official", "family": "Doe", "given": ["Jane", "Marie"] },
            "additional_names": [
                { "use_type": "maiden", "family": "Roe", "given": ["Jane"] },
                { "use_type": "usual", "family": "Doe", "given": ["Marie"] }
            ]
        });
        assert_eq!(lay(held.clone(), "PID|1||123||DOE^JANE"), held);
        // A middle name that it does give is taken, and so is a new first name.
        let after = lay(held.clone(), "PID|1||123||Doe^Jane^Mary");
        assert_eq!(after["name"]["given"], json!(["Jane", "Mary"]));
        assert_eq!(after["additional_names"], held["additional_names"]);
        let after = lay(held.clone(), "PID|1||123||Doe^Joan");
        assert_eq!(after["name"]["given"], json!(["Joan"]));

        // A new surname is theirs whatever they are called by, and changes no former name.
        let after = lay(held.clone(), "PID|1||123||Evans^Jane^Marie");
        assert_eq!(after["name"]["family"], "Evans");
        assert_eq!(after["additional_names"][0], held["additional_names"][0]);
        assert_eq!(after["additional_names"][1]["family"], "Evans");
        // One of their own stays as it is.
        let mut own = held.clone();
        own["additional_names"][1]["family"] = json!("Smith");
        let after = lay(own, "PID|1||123||Evans^Jane^Marie");
        assert_eq!(after["additional_names"][1]["family"], "Smith");

        // The message says that they go by another name now.
        let after = lay(held.clone(), "PID|1||123||Doe^Jane^Marie~Doe^Janie^^^^^D");
        assert_eq!(
            after["additional_names"],
            json!([held["additional_names"][0], { "use_type": "usual", "family": "Doe", "given": ["Janie"] }])
        );
    }

    #[test]
    fn a_usual_name_held_in_a_list_of_names_is_kept() {
        let held = json!({ "name": [
            { "use": "usual", "given": ["Marie"], "family": "Doe" },
            { "use": "official", "given": ["Jane", "Marie"], "family": "Doe" }
        ] });
        let after = lay(held.clone(), "PID|1||123||Doe^Jane^Mary");
        assert_eq!(after["name"]["given"], json!(["Jane", "Mary"]));
        assert_eq!(after["additional_names"], json!([held["name"][0]]));
    }
}
