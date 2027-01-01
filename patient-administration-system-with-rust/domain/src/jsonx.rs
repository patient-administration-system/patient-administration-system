//! JSON helpers that cannot panic. `value["key"] = x` panics when the value is not an object (or null), so
//! the code that builds a FHIR resource field by field goes through [`set`] instead.

use serde_json::Value;

static NULL: Value = Value::Null;

/// `v[key]` without the panic: the member, or JSON null when `v` is not an object or has no such member. Read
/// chains (`at(at(v, "a"), "b")`) end in null, as `Value`'s own indexing does for a missing key.
pub fn at<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap_or(&NULL)
}

/// Set `key` to `val` when `v` is an object; do nothing when it is not (a resource built from `json!({..})`
/// always is).
pub fn set(v: &mut Value, key: &str, val: Value) {
    if let Value::Object(map) = v {
        map.insert(key.to_string(), val);
    }
}

/// The JSON of `value`, for an audit record or an outbox event. A type that derives `Serialize` cannot fail
/// here; if one ever does, the snapshot is JSON null ("not recorded", never an empty object or a zero), and the
/// failure is logged with the type's name so the defect is found, not hidden.
pub fn snapshot<T: serde::Serialize>(value: &T) -> Value {
    match serde_json::to_value(value) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(
                kind = std::any::type_name::<T>(),
                "snapshot not recorded: {e}"
            );
            Value::Null
        }
    }
}

/// What is wrong with a JSON document, without anything it holds (NFR-33): `serde_json`'s own message quotes the value.
pub fn fault(e: &serde_json::Error) -> String {
    let said = e.to_string();
    // The name of a missing field is this program's, and so is what it expected.
    let reason = if said.starts_with("missing field `") {
        said.split(" at line ").next().map(ToString::to_string)
    } else {
        said.rsplit_once(", expected ").map(|(_, rest)| {
            let wanted = rest.split(" at line ").next().unwrap_or(rest);
            format!(
                "expected {}",
                wanted.split(" but ").next().unwrap_or(wanted)
            )
        })
    };
    let reason = reason.unwrap_or_else(|| "not in the form asked for".to_string());
    if e.line() == 0 {
        reason
    } else {
        format!("{reason} at line {} column {}", e.line(), e.column())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_says_what_was_wanted_and_never_what_was_sent() {
        #[derive(Debug, serde::Deserialize)]
        #[expect(dead_code, reason = "read only by the parser")]
        struct Asked {
            count: u8,
            day: Option<jiff::civil::Date>,
        }
        let fault = |s: &str| super::fault(&serde_json::from_str::<Asked>(s).unwrap_err());
        assert_eq!(fault("{}"), "missing field `count` at line 1 column 2");
        let wrong = fault(r#"{"count":"Jane Doe, expected nobody"}"#);
        assert!(wrong.starts_with("expected u8 at line 1"), "{wrong}");
        for sent in [
            r#"{"count":1,"day":"Jane"}"#,
            r#"{"count":"Jane"}"#,
            r#"{"count":1,"Jane"}"#,
        ] {
            assert!(!fault(sent).contains("Jane"), "{}", fault(sent));
        }
    }
    use serde_json::json;

    #[test]
    fn a_key_is_set_on_an_object_and_a_non_object_is_left_alone() {
        let mut o = json!({ "a": 1 });
        set(&mut o, "b", json!(2));
        set(&mut o, "a", json!(3));
        assert_eq!(o, json!({ "a": 3, "b": 2 }));
        let mut not_object = json!([1]);
        set(&mut not_object, "k", json!(1));
        assert_eq!(not_object, json!([1]));
    }

    #[test]
    fn a_missing_member_reads_as_null_all_the_way_down() {
        let v = json!({ "a": { "b": 1 } });
        assert_eq!(at(at(&v, "a"), "b"), &json!(1));
        assert!(at(at(&v, "x"), "y").is_null());
        assert!(at(&json!([1]), "k").is_null());
    }

    #[test]
    fn a_snapshot_is_the_value_or_null_when_it_cannot_be_serialised() {
        assert_eq!(snapshot(&json!({ "a": 1 })), json!({ "a": 1 }));
        assert_eq!(snapshot(&vec![1, 2]), json!([1, 2]));
        // A map with a non-string key cannot become a JSON object.
        let bad: std::collections::BTreeMap<(i32, i32), i32> = [((1, 2), 3)].into();
        assert_eq!(snapshot(&bad), Value::Null);
    }
}
