//! A person's name, read one way everywhere: a message template (FR-249), an HL7 v2 message, a page and a printed
//! letter.
//!
//! The upstream person record is FHIR-flavoured: `name` may be one object or a list of them, and `given` may
//! be one string or a list. The given names after the first are the middle names. Many people go by one of them
//! (FR-283): the record then holds a second name marked `usual`, in the list or in `additional_names`.

use jiff::civil::Date;
use serde_json::{Map, Value};

use super::contact_points::{marked, today, usable};

fn text_of(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// Every given name, in order, from a string or a list of strings.
fn given_names(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(_)) => text_of(v).into_iter().collect(),
        Some(Value::Array(a)) => a.iter().filter_map(|g| text_of(Some(g))).collect(),
        _ => Vec::new(),
    }
}

/// One name or a list of them, as a list.
fn entries(v: Option<&Value>) -> Vec<&Value> {
    match v {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(one) if !one.is_null() => vec![one],
        _ => Vec::new(),
    }
}

/// The person's own names: `name`, or `names` in a record that has none.
fn own_names(record: &Map<String, Value>) -> Vec<&Value> {
    let names = entries(record.get("name"));
    if names.is_empty() {
        entries(record.get("names"))
    } else {
        names
    }
}

/// The name a person is recorded under: the one marked `official`, else the first that is still theirs, else the
/// first.
fn recorded<'a>(names: &[&'a Value], today: Date) -> Option<&'a Value> {
    let current = || names.iter().filter(|n| usable(n, today));
    current()
        .find(|n| marked(n, "official"))
        .or_else(|| current().next())
        .or_else(|| names.first())
        .copied()
}

/// The entry a person is recorded under, as the record holds it.
pub fn main(record: &Map<String, Value>, today: Date) -> Option<&Value> {
    recorded(&own_names(record), today)
}

/// The name marked `usual` that a person goes by, when it is not the one they are recorded under. One marked `old`,
/// or outside its `period`, is not theirs any more.
pub fn usual(record: &Map<String, Value>, today: Date) -> Option<&Value> {
    let names = own_names(record);
    let main = recorded(&names, today);
    names
        .into_iter()
        .filter(|n| !main.is_some_and(|m| std::ptr::eq(m, *n)))
        .chain(entries(record.get("additional_names")))
        .find(|n| marked(n, "usual") && usable(n, today))
}

/// A person's name in its parts. A part the record does not give is empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonName {
    /// The first given name.
    pub given: String,
    /// Every given name after the first, joined with a space.
    pub middle: String,
    pub family: String,
    /// The name as one piece: its own text when it has one, else the parts joined.
    pub text: String,
    /// The given name they go by, when it is not the first one: often a middle name.
    pub goes_by: Option<GoesBy>,
}

/// The name a person goes by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoesBy {
    pub given: String,
    pub family: String,
}

/// Every given name of the name they are recorded under, in order.
pub fn all_given(record: &Map<String, Value>, today: Date) -> Vec<String> {
    let main = recorded(&own_names(record), today);
    given_names(main.and_then(|n| n.get("given")))
}

/// Read the name in an upstream person record as it is on `today`.
pub fn read(record: &Map<String, Value>, today: Date) -> PersonName {
    let main = recorded(&own_names(record), today);
    let part = |key: &str| main.and_then(|n| n.get(key));
    let mut all = given_names(part("given")).into_iter();
    // RCA-DECL-1: a name with no given or no family part is written with an empty one, which a reader can test.
    let given = all.next().unwrap_or(String::new());
    let middle = all.collect::<Vec<_>>().join(" ");
    let family = text_of(part("family")).unwrap_or(String::new());
    let text = text_of(part("text"))
        .or_else(|| text_of(main))
        .unwrap_or_else(|| {
            [&given, &middle, &family]
                .into_iter()
                .filter(|p| !p.is_empty())
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        });
    let goes_by = usual(record, today).and_then(|n| {
        let called = given_names(n.get("given")).into_iter().next().or_else(|| {
            // One held only as text is taken whole.
            let whole = text_of(n.get("text")).or_else(|| text_of(Some(n)));
            whole.filter(|_| text_of(n.get("family")).is_none())
        })?;
        (called != given).then(|| GoesBy {
            given: called,
            family: text_of(n.get("family")).unwrap_or(family.clone()),
        })
    });
    PersonName {
        given,
        middle,
        family,
        text,
        goes_by,
    }
}

impl PersonName {
    /// What to call them: the name they go by, else the first given name, else, for a name with no parts at all, its
    /// whole text, so a person known by one name is greeted by it.
    pub fn called(&self) -> &str {
        match &self.goes_by {
            Some(n) => &n.given,
            None if self.given.is_empty() && self.family.is_empty() => &self.text,
            None => &self.given,
        }
    }
}

/// The person as a template sees them: the same record, with `name` made one object in which
///
/// - `given` is one string, what to call them ([`PersonName::called`]): the name they go by, else the first given
///   name;
/// - `given_names` is every given name as recorded, as a list, and `middle` those after the first, as a string;
/// - `family` is a string, empty when there is none;
/// - `text` is the name as one piece: its own text when it has one, else the parts joined.
///
/// Anything else on the name (a `use`, a `prefix`) is kept. A record with no usable name gets empty strings,
/// so `{{ patient.name.given }}` never fails to render.
pub fn for_templates(person: &Value) -> Value {
    let mut out = person.clone();
    let Some(record) = out.as_object_mut() else {
        return out;
    };
    let today = today();
    let read = read(record, today);
    let mut name = match recorded(&own_names(record), today) {
        Some(Value::Object(o)) => o.clone(),
        _ => Map::new(),
    };
    let all = given_names(name.get("given"));
    name.insert("given".into(), Value::String(read.called().to_string()));
    name.insert(
        "given_names".into(),
        Value::Array(all.into_iter().map(Value::String).collect()),
    );
    name.insert("middle".into(), Value::String(read.middle));
    name.insert("family".into(), Value::String(read.family));
    name.insert("text".into(), Value::String(read.text));
    record.insert("name".into(), Value::Object(name));
    out
}

#[cfg(test)]
mod tests {
    use super::{all_given, for_templates, read};
    use serde_json::{Value, json};

    /// A null `name` is no name, so `names` is read instead.
    #[test]
    fn a_null_name_does_not_hide_names() {
        let n = named(&json!({ "name": null, "names": [{ "given": ["Jane"], "family": "Doe" }] }));
        assert_eq!(n.text, "Jane Doe");
    }

    #[test]
    fn all_given_lists_every_given_name_of_the_recorded_name() {
        let record = json!({ "name": [
            { "use": "usual", "given": ["Marie"] },
            { "use": "official", "given": ["Jane", "Marie"], "family": "Doe" }
        ] });
        let today = jiff::civil::date(2026, 12, 25);
        assert_eq!(
            all_given(record.as_object().unwrap(), today),
            ["Jane", "Marie"]
        );
    }

    #[test]
    fn a_name_has_one_shape_however_the_record_holds_it() {
        for (name, given, all, family, text) in [
            (
                json!({ "given": ["Jane", " ", "Q"], "family": "Doe" }),
                "Jane",
                json!(["Jane", "Q"]),
                "Doe",
                "Jane Q Doe",
            ),
            (
                json!([{ "given": " Jane ", "family": "Doe", "text": "Dr Jane Doe" }]),
                "Jane",
                json!(["Jane"]),
                "Doe",
                "Dr Jane Doe",
            ),
            // One name only: the patient is greeted by it.
            (
                json!({ "text": "Suharto" }),
                "Suharto",
                json!([]),
                "",
                "Suharto",
            ),
            (json!("Suharto"), "Suharto", json!([]), "", "Suharto"),
            (json!({ "family": "Doe" }), "", json!([]), "Doe", "Doe"),
            (json!({ "given": " " }), "", json!([]), "", ""),
            (json!(null), "", json!([]), "", ""),
        ] {
            let out = for_templates(&json!({ "name": name, "id": 7 }));
            assert_eq!(out["id"], 7, "the rest of the record is kept");
            assert_eq!(
                (&out["name"]["given"], &out["name"]["family"]),
                (&json!(given), &json!(family)),
                "{name}"
            );
            assert_eq!(out["name"]["given_names"], all, "{name}");
            assert_eq!(out["name"]["text"], text, "{name}");
        }
    }

    fn named(record: &Value) -> super::PersonName {
        read(record.as_object().unwrap(), jiff::civil::date(2026, 12, 25))
    }

    /// FR-283: the given names after the first are the middle names, however many there are.
    #[test]
    fn every_given_name_after_the_first_is_a_middle_name() {
        for (given, first, middle) in [
            (json!(["Jane"]), "Jane", ""),
            (json!(["Jane", "Marie"]), "Jane", "Marie"),
            (json!(["Jane", "Marie", " ", "Anne"]), "Jane", "Marie Anne"),
            // One string is one name: nobody can say where it would be cut.
            (json!("Mary Jane"), "Mary Jane", ""),
        ] {
            let n = named(&json!({ "name": { "given": given, "family": "Doe" } }));
            assert_eq!((n.given.as_str(), n.middle.as_str()), (first, middle));
            assert_eq!(n.goes_by, None);
            assert_eq!(n.called(), first);
        }
        let n = for_templates(&json!({ "name": { "given": ["Jane", "Marie", "Anne"] } }));
        assert_eq!(n["name"]["middle"], "Marie Anne");
    }

    /// FR-283: a person is called by the name marked `usual`, and stays recorded under the other.
    #[test]
    fn a_person_who_goes_by_their_middle_name_is_called_by_it() {
        let full = json!({ "use_type": "official", "given": ["Jane", "Marie"], "family": "Doe" });
        let usual = json!({ "use_type": "usual", "given": ["Marie"], "family": "Doe" });
        for record in [
            json!({ "name": full, "additional_names": [{ "use_type": "maiden", "given": ["Jane"], "family": "Roe" }, usual] }),
            // As FHIR lists them, in either order.
            json!({ "name": [{ "use": "usual", "given": ["Marie"] }, { "use": "official", "given": ["Jane", "Marie"], "family": "Doe" }] }),
            json!({ "names": [full, usual] }),
            json!({ "name": full, "additional_names": [{ "use": "usual", "text": "Marie" }] }),
        ] {
            let n = named(&record);
            assert_eq!(n.called(), "Marie", "{record}");
            assert_eq!(n.goes_by.as_ref().unwrap().family, "Doe");
            assert_eq!((n.given.as_str(), n.middle.as_str()), ("Jane", "Marie"));
            assert_eq!(n.text, "Jane Marie Doe");
            let t = for_templates(&record);
            assert_eq!(t["name"]["given"], "Marie");
            assert_eq!(t["name"]["given_names"], json!(["Jane", "Marie"]));
            assert_eq!(t["name"]["text"], "Jane Marie Doe");
        }
    }

    #[test]
    fn a_name_that_is_not_theirs_now_or_is_not_the_usual_one_is_not_used() {
        for other in [
            json!({ "use": "old", "given": ["Marie"] }),
            json!({ "use": "maiden", "given": ["Marie"] }),
            json!({ "use": "nickname", "given": ["Marie"] }),
            json!({ "use": "usual", "given": ["Marie"], "period": { "end": "2025" } }),
            json!({ "use": "usual", "given": ["Marie"], "period": { "start": "2027-01-01" } }),
            // The same first name, or none.
            json!({ "use": "usual", "given": ["Jane"] }),
            json!({ "use": "usual", "family": "Doe", "text": "Ms Doe" }),
        ] {
            let n = named(&json!({
                "name": { "given": ["Jane", "Marie"], "family": "Doe" },
                "additional_names": [other]
            }));
            assert_eq!((n.goes_by.as_ref(), n.called()), (None, "Jane"), "{other}");
        }
        // The only name on the record may be marked `usual`: it is the one they are recorded under.
        let n = named(&json!({ "name": { "use": "usual", "given": ["Jane", "Marie"] } }));
        assert_eq!((n.goes_by.as_ref(), n.called()), (None, "Jane"));
        // A name that has ended is not the recorded one while another is current.
        let n = named(&json!({ "name": [
            { "use": "old", "given": ["Jo"], "family": "Roe" }, { "given": ["Jane"], "family": "Doe" }
        ] }));
        assert_eq!(n.text, "Jane Doe");
        let n = named(&json!({ "name": [{ "use": "old", "given": ["Jo"], "family": "Roe" }] }));
        assert_eq!(n.text, "Jo Roe");
    }
}
