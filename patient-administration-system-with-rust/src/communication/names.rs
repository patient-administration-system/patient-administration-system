//! A person's name as a message template reads it (FR-249).
//!
//! The upstream person record is FHIR-flavoured: `name` may be one object or a list of them, and `given` may
//! be one string or a list. A template that says `{{ patient.name.given }}` printed a list as it stood
//! (`Hello ["Jane", "Q"],`), and greeted nobody at all when the name was a list or was held only as text.
//! [`for_templates`] gives the template one shape whatever came in.

use serde_json::{Map, Value};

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

/// The person as a template sees them: the same record, with `name` made one object in which
///
/// - `given` is one string: the first given name, or, for a name with no parts at all, its whole text, so a
///   person known by one name is greeted by it;
/// - `given_names` is every given name, as a list;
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
    let source = match record.get("name").or_else(|| record.get("names")) {
        Some(Value::Array(a)) => a.first().cloned(),
        Some(other) => Some(other.clone()),
        None => None,
    };
    let mut name = match &source {
        Some(Value::Object(o)) => o.clone(),
        _ => Map::new(),
    };
    let all = given_names(name.get("given"));
    // RCA-DECL-1: a name with no family part is written with an empty one, which a template can test.
    let family = text_of(name.get("family")).unwrap_or(String::new());
    let whole = text_of(name.get("text"))
        .or_else(|| text_of(source.as_ref()))
        .or_else(|| {
            let parts: Vec<&str> = all
                .iter()
                .map(String::as_str)
                .chain((!family.is_empty()).then_some(family.as_str()))
                .collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        })
        // RCA-DECL-1: a record with no name at all is written with an empty one.
        .unwrap_or(String::new());
    let given = match all.first() {
        Some(first) => first.clone(),
        None if family.is_empty() => whole.clone(),
        None => String::new(),
    };
    name.insert("given".into(), Value::String(given));
    name.insert(
        "given_names".into(),
        Value::Array(all.into_iter().map(Value::String).collect()),
    );
    name.insert("family".into(), Value::String(family));
    name.insert("text".into(), Value::String(whole));
    record.insert("name".into(), Value::Object(name));
    out
}

#[cfg(test)]
mod tests {
    use super::for_templates;
    use serde_json::json;

    fn greet(name: serde_json::Value) -> String {
        let mut ctx = tera::Context::new();
        ctx.insert(
            "patient",
            &for_templates(&json!({ "name": name, "id": "p1" })),
        );
        tera::Tera::one_off(
            r#"Hello {{ patient.name.given | default(value="") }}, ({{ patient.name.text }})"#,
            &ctx,
            false,
        )
        .unwrap()
    }

    #[test]
    fn test_a_template_greets_a_person_by_name_whatever_shape_the_record_has() {
        // The shape the upstream sends: a list of given names. It used to print the list.
        assert_eq!(
            greet(json!({ "given": ["Jane", "Q"], "family": "Doe" })),
            "Hello Jane, (Jane Q Doe)"
        );
        // A list of names: the first is used. It used to greet nobody.
        assert_eq!(
            greet(json!([{ "given": ["Siân"], "family": "Evans" }, { "given": ["Other"] }])),
            "Hello Siân, (Siân Evans)"
        );
        // One string, as before.
        assert_eq!(
            greet(json!({ "given": "Ada", "family": "Lovelace" })),
            "Hello Ada, (Ada Lovelace)"
        );
        // A name held only as text, or that is itself a string: the person is greeted by it.
        assert_eq!(greet(json!({ "text": " Björk " })), "Hello Björk, (Björk)");
        assert_eq!(greet(json!("毛泽东")), "Hello 毛泽东, (毛泽东)");
        // A family name alone is not used as a greeting.
        assert_eq!(greet(json!({ "family": "Davies" })), "Hello , (Davies)");
        // The name's own text wins as the whole name.
        assert_eq!(
            greet(json!({ "text": "Dr J. Doe", "given": ["Jane"], "family": "Doe" })),
            "Hello Jane, (Dr J. Doe)"
        );
        // Nothing usable still renders.
        assert_eq!(
            greet(json!({ "given": [7, ""], "family": null })),
            "Hello , ()"
        );
        assert_eq!(greet(json!(null)), "Hello , ()");
    }

    #[test]
    fn test_the_rest_of_the_record_and_of_the_name_is_kept() {
        let p = for_templates(
            &json!({ "id": "p1", "birth_date": "1990-01-02", "name": { "given": ["Jane"], "use": "official" } }),
        );
        assert_eq!(p["id"], "p1");
        assert_eq!(p["birth_date"], "1990-01-02");
        assert_eq!(p["name"]["use"], "official");
        assert_eq!(p["name"]["given_names"], json!(["Jane"]));
        // Not an object: handed back as it came.
        assert_eq!(for_templates(&json!("x")), json!("x"));
    }
}
