//! The writable part of the R5 Patient and Practitioner views (FR-285).
//! Only recognised fields cross the boundary. A field we cannot store is an
//! error, especially a period or use that might retire a contact point.

use crate::{Error, Result};
use serde_json::{Map, Value, json};

type Fields = Map<String, Value>;

fn invalid() -> Error {
    Error::validation("Unsupported or invalid Patient or Practitioner field")
}

fn object(value: Value, keys: &[&str]) -> Result<Fields> {
    match value {
        Value::Object(fields) if fields.keys().all(|k| keys.contains(&k.as_str())) => Ok(fields),
        _ => Err(invalid()),
    }
}

fn string(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(invalid)
}

fn strings(value: Value) -> Result<Vec<Value>> {
    match value {
        Value::Array(items)
            if !items.is_empty() && items.iter().all(|item| string(item).is_ok()) =>
        {
            Ok(items)
        }
        _ => Err(invalid()),
    }
}

fn code(value: &Value, allowed: &[&str]) -> Result<()> {
    if allowed.contains(&string(value)?) {
        Ok(())
    } else {
        Err(invalid())
    }
}

fn usage(fields: &mut Fields, allowed: &[&str]) -> Result<()> {
    if let Some(value) = fields.remove("use") {
        code(&value, allowed)?;
        fields.insert("use_type".into(), value);
    }
    Ok(())
}

fn name(value: Value) -> Result<Value> {
    let mut fields = object(value, &["family", "given", "prefix", "suffix", "use"])?;
    usage(&mut fields, &["official", "usual"])?;
    string(fields.get("family").ok_or_else(invalid)?)?;
    if !fields.contains_key("given") {
        return Err(invalid());
    }
    for key in ["given", "prefix", "suffix"] {
        if let Some(v) = fields.remove(key) {
            fields.insert(key.into(), Value::Array(strings(v)?));
        }
    }
    Ok(Value::Object(fields))
}

fn address(value: Value) -> Result<Value> {
    let mut fields = object(
        value,
        &["line", "city", "state", "postalCode", "country", "use"],
    )?;
    usage(&mut fields, &["home", "work", "temp", "old", "billing"])?;
    if let Some(lines) = fields.remove("line") {
        let lines = strings(lines)?;
        if lines.len() > 2 {
            return Err(invalid());
        }
        fields.extend(
            ["line1".to_string(), "line2".to_string()]
                .into_iter()
                .zip(lines),
        );
    }
    if let Some(postcode) = fields.remove("postalCode") {
        fields.insert("postal_code".into(), postcode);
    }
    if fields.is_empty() || fields.values().any(|v| string(v).is_err()) {
        return Err(invalid());
    }
    Ok(Value::Object(fields))
}

fn telecom(value: Value) -> Result<Value> {
    let mut fields = object(value, &["system", "value", "use"])?;
    usage(&mut fields, &["home", "work", "temp", "old", "mobile"])?;
    code(
        fields.get("system").ok_or_else(invalid)?,
        &["phone", "fax", "email", "pager", "url", "sms", "other"],
    )?;
    string(fields.get("value").ok_or_else(invalid)?)?;
    Ok(Value::Object(fields))
}

fn identifier(value: Value) -> Result<Value> {
    let mut fields = object(value, &["system", "value", "use", "type", "assigner"])?;
    usage(
        &mut fields,
        &["usual", "official", "temp", "secondary", "old"],
    )?;
    string(fields.get("value").ok_or_else(invalid)?)?;
    if let Some(system) = fields.get("system") {
        let uri = string(system)?;
        // The R5 view uses type.text only when the identifier has no URI.
        if fields.contains_key("type") || !uri.contains(':') || uri.contains(char::is_whitespace) {
            return Err(invalid());
        }
    }
    for (key, part) in [("type", "text"), ("assigner", "display")] {
        if let Some(v) = fields.remove(key) {
            let text = object(v, &[part])?.remove(part).ok_or_else(invalid)?;
            string(&text)?;
            fields.insert(key.into(), text);
        }
    }
    Ok(Value::Object(fields))
}

fn list(value: Value, convert: fn(Value) -> Result<Value>) -> Result<Vec<Value>> {
    let Value::Array(items) = value else {
        return Err(invalid());
    };
    items.into_iter().map(convert).collect()
}

/// The service allocates the id on POST. On PUT the URL identifies the record.
pub(super) fn decode(kind: &str, body: Value) -> Result<Fields> {
    let mut fields = object(
        body,
        &[
            "resourceType",
            "id",
            "active",
            "gender",
            "birthDate",
            "name",
            "address",
            "telecom",
            "identifier",
        ],
    )?;
    if fields
        .remove("resourceType")
        .as_ref()
        .is_none_or(|t| t != kind)
    {
        return Err(Error::validation(
            "resourceType must match the requested resource",
        ));
    }
    fields.remove("id");
    if fields.get("active").is_some_and(|v| !v.is_boolean()) {
        return Err(invalid());
    }
    if let Some(gender) = fields.get("gender") {
        code(gender, &["male", "female", "other", "unknown"])?;
    }
    if let Some(date) = fields.remove("birthDate") {
        let raw = string(&date)?;
        if raw.len() != 10 || raw.starts_with("0000") || raw.parse::<jiff::civil::Date>().is_err() {
            return Err(invalid());
        }
        fields.insert("birth_date".into(), date);
    }
    let names = list(fields.remove("name").ok_or_else(invalid)?, name)?;
    let usual = |n: &Value| n.get("use_type").is_some_and(|u| u == "usual");
    let primary = match names.as_slice() {
        [one] => one,
        [a, b] if usual(a) != usual(b) => {
            let (primary, other) = if usual(a) { (b, a) } else { (a, b) };
            fields.insert("additional_names".into(), json!([other]));
            primary
        }
        _ => return Err(invalid()),
    };
    fields.insert("name".into(), primary.clone());
    if let Some(v) = fields.remove("address") {
        fields.insert("addresses".into(), Value::Array(list(v, address)?));
    }
    if let Some(v) = fields.remove("telecom") {
        fields.insert("telecom".into(), Value::Array(list(v, telecom)?));
    }
    if let Some(v) = fields.remove("identifier") {
        fields.insert("identifiers".into(), Value::Array(list(v, identifier)?));
        if kind == "Patient" {
            crate::upstream::check_patient_identifiers(&fields)?;
        }
    }
    Ok(fields)
}

/// Upstream PUT replaces the whole record. Retain what the FHIR view omits.
pub(super) fn update(mut current: Fields, mut changes: Fields) -> Fields {
    let replaces_usual = changes.contains_key("additional_names")
        || changes
            .get("name")
            .and_then(|n| n.get("use_type"))
            .is_some_and(|u| u == "usual");
    if replaces_usual {
        let usual = crate::communication::names::usual(
            &current,
            crate::communication::contact_points::today(),
        );
        let mut kept: Vec<Value> = current
            .get("additional_names")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|n| Some(*n) != usual)
            .cloned()
            .collect();
        if let Some(Value::Array(names)) = changes.get_mut("additional_names") {
            names.extend(kept);
        } else if current.contains_key("additional_names") {
            if kept.is_empty() {
                current.remove("additional_names");
            } else {
                kept.shrink_to_fit();
                changes.insert("additional_names".into(), Value::Array(kept));
            }
        }
    }
    if let (Some(Value::Array(ids)), Some(Value::Array(old))) =
        (changes.get_mut("identifiers"), current.get("identifiers"))
    {
        // A URI in Identifier.system can hide the service's identifier_type.
        for id in ids.iter_mut().filter_map(Value::as_object_mut) {
            if !id.contains_key("type")
                && let Some(original) = old.iter().find(|v| {
                    v.get("value") == id.get("value") && v.get("system") == id.get("system")
                })
                && let Some(kind) = original
                    .get("type")
                    .or_else(|| original.get("identifier_type"))
            {
                id.insert("type".into(), kind.clone());
            }
        }
    }
    current.extend(changes);
    current
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::fhir::r5;
    use uuid::Uuid;

    #[test]
    fn reject_unrepresentable_fields_without_echoing_them() {
        let mut patient = json!({
            "resourceType": "Patient", "name": [{"family": "Jones", "given": ["Ada"]}]
        });
        assert!(decode("Practitioner", patient.clone()).is_err());
        assert!(decode("Patient", json!("private")).is_err());
        for (key, value) in [
            ("tax_id", json!("private")),
            (
                "identifier",
                json!([{"value":"private", "system":"urn:test", "type":{"text":"MRN"}}]),
            ),
            ("birthDate", json!("2025-02-29")),
            ("birthDate", json!("2020")),
            ("gender", json!("private")),
            ("active", json!("yes")),
            (
                "telecom",
                json!([{"system":"phone","value":"private","period":{"end":"2020"}}]),
            ),
            (
                "telecom",
                json!([{"system":"phone","value":"private","use":"retired"}]),
            ),
            ("address", json!([{"line":["one","two","private"]}])),
            (
                "identifier",
                json!([{"value":"private", "assigner":{"reference":"Organization/1"}}]),
            ),
            ("name", json!({"given":["private"]})),
            ("name", json!([{"family":"Jones","given":[]}])),
            (
                "name",
                json!([{"family":"Jones","given":["private"],"use":"old"}]),
            ),
        ] {
            let mut bad = patient.clone();
            bad[key] = value;
            let error = decode("Patient", bad).unwrap_err();
            assert!(!error.client_message().contains("private"));
        }
        patient["id"] = json!("ignored-client-id");
        assert!(!decode("Patient", patient).unwrap().contains_key("id"));
    }

    #[test]
    fn update_preserves_private_fields_names_and_identifier_type() {
        let old = json!({
            "name":{"family":"Jones","given":["Robert"]},
            "additional_names":[
                {"family":"Jones","given":["Rob"],"use_type":"usual"},
                {"family":"Smith","given":["Robert"],"use_type":"old"}
            ],
            "tax_id":"private", "deceased":false,
            "telecom":[{"system":"phone","use_type":"old","value":"01234"}],
            "identifiers":[{"identifier_type":"MRN","system":"urn:example:hospital","value":"123","use_type":"official","assigner":"Hospital"}]
        });
        let body = json!({
            "resourceType":"Patient",
            "name":[
                {"family":"Jones","given":["Bob"],"use":"usual"},
                {"family":"Jones","given":["Robert"],"use":"official","prefix":["Mr"]}
            ],
            "identifier":[{"system":"urn:example:hospital","value":"123","use":"official","assigner":{"display":"Hospital"}}]
        });
        let fields = update(
            old.as_object().unwrap().clone(),
            decode("Patient", body.clone()).unwrap(),
        );
        assert_eq!(fields["tax_id"], "private");
        assert_eq!(fields["deceased"], false);
        assert_eq!(fields["telecom"], old["telecom"]);
        assert_eq!(fields["identifiers"][0]["type"], "MRN");
        assert_eq!(fields["additional_names"][1], old["additional_names"][1]);
        let resource = r5::person("Patient", Uuid::new_v4(), &fields);
        assert_eq!(resource["name"], json!([body["name"][1], body["name"][0]]));
        assert_eq!(resource["identifier"], body["identifier"]);
        assert_eq!(resource["telecom"][0]["use"], "old");
        assert!(!resource.to_string().contains("private"));
        assert!(!resource.to_string().contains("Smith"));
    }

    #[test]
    fn update_with_single_usual_name_replaces_existing_usual_and_keeps_former_names() {
        let old = json!({
            "name":{"family":"Jones","given":["Robert"],"use_type":"official"},
            "additional_names":[
                {"family":"Jones","given":["Rob"],"use_type":"usual"},
                {"family":"Smith","given":["Robert"],"use_type":"old"}
            ]
        });
        let body = json!({
            "resourceType":"Patient",
            "name":[{"family":"Jones","given":["Bobby"],"use":"usual"}]
        });
        let fields = update(
            old.as_object().unwrap().clone(),
            decode("Patient", body.clone()).unwrap(),
        );
        assert_eq!(
            fields["additional_names"],
            json!([old["additional_names"][1]])
        );
        let resource = r5::person("Patient", Uuid::new_v4(), &fields);
        assert_eq!(resource["name"], body["name"]);
        assert!(!resource.to_string().contains("Rob"));
        assert!(!resource.to_string().contains("Smith"));
    }
}
