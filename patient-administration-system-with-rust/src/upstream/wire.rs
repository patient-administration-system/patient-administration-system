//! What person-service and worker-service say on the wire, and what the PAS makes of it (FND-144).
//!
//! The two services answer alike. A success is bare JSON and a refusal is an RFC 9457 problem. Releases before that put
//! both in `{ success, data, error }`, which is still read. Their records are the PAS's, but for a few fields:
//!
//! - an identifier is `{ identifier_type, system, value }`, all three required. The PAS says `type`, and gives a system
//!   only when it knows one;
//! - what a name, address, telephone number or identifier is for is `use_type`. The PAS writes `use` too, and a field
//!   the services do not know is dropped without a word: an old address would come back as a current one;
//! - `gender` is required.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::upstream::{MergeOutcome, UpstreamAuditEntry};
use crate::{Error, Result};

/// The identifier types the services know. Any other is `OTHER`.
const TYPES: [&str; 7] = ["MRN", "SSN", "DL", "NPI", "PPN", "TAX", "ODS"];

/// What a use can be, and the lists it is said in. The services refuse a whole record for a use they do not know.
const USES: [(&str, &[&str]); 4] = [
    (
        "identifiers",
        &["usual", "official", "temp", "secondary", "old"],
    ),
    (
        "additional_names",
        &[
            "usual",
            "official",
            "temp",
            "nickname",
            "anonymous",
            "old",
            "maiden",
        ],
    ),
    ("telecom", &["home", "work", "temp", "old", "mobile"]),
    ("addresses", &["home", "work", "temp", "old", "billing"]),
];

fn text<'a>(of: &'a Value, key: &str) -> Option<&'a str> {
    of.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Send a request and read the answer as JSON.
///
/// # Errors
/// `NotFound`, `Validation` or `Conflict` when the service says so in its own words, and `Upstream` for anything else.
async fn answer(rb: reqwest::RequestBuilder) -> Result<Value> {
    let resp = rb
        .send()
        .await
        .map_err(|e| super::unreachable("transport", e))?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| super::unreachable("read body", e))?;
    let odd = |what: &str| Error::upstream(format!("{what} ({status}): body bytes={}", body.len()));
    let value: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) if status.is_success() && body.is_empty() => Value::Null,
        Err(_) => return Err(odd("answer is not JSON")),
    };
    if let Some(success) = value.get("success").and_then(Value::as_bool) {
        if let Some(e) = value.get("error").filter(|_| !success) {
            return Err(refusal(status, text(e, "code"), text(e, "message"))
                .unwrap_or_else(|| odd("refusal without a code")));
        }
        return match value {
            Value::Object(mut envelope) if success && status.is_success() => {
                Ok(envelope.remove("data").unwrap_or(Value::Null))
            }
            _ => Err(odd("refusal without an error")),
        };
    }
    if status.is_success() {
        return Ok(value);
    }
    let said = text(&value, "detail").or_else(|| text(&value, "title"));
    Err(refusal(status, text(&value, "code"), said)
        .unwrap_or_else(|| odd("refusal without a code")))
}

/// A refusal in the service's own words. Only its code and its sentence: the people a create may duplicate come in
/// `errors`, and the caller may not be allowed to see them.
fn refusal(status: reqwest::StatusCode, code: Option<&str>, said: Option<&str>) -> Option<Error> {
    let msg = format!("upstream {}: {}", code?, said?);
    Some(match status.as_u16() {
        404 => Error::NotFound(msg),
        400 | 422 => Error::Validation(msg),
        409 => Error::Conflict(msg),
        _ => Error::Upstream(msg),
    })
}

fn typed<T: DeserializeOwned>(value: Value) -> Result<T> {
    // serde's text can quote the value, which may be a patient's.
    serde_json::from_value(value)
        .map_err(|e| Error::upstream(format!("unexpected answer: {:?}", e.classify())))
}

/// Send a request answered with one record.
pub(super) async fn one<T: DeserializeOwned>(rb: reqwest::RequestBuilder) -> Result<T> {
    match answer(rb).await? {
        Value::Null => Err(Error::upstream("the answer was empty")),
        mut value => {
            incoming(&mut value);
            typed(value)
        }
    }
}

/// Send a request whose answer is passed on as it is, such as a person's own copy of their record.
pub(super) async fn as_sent(rb: reqwest::RequestBuilder) -> Result<Value> {
    match answer(rb).await? {
        Value::Null => Err(Error::upstream("the answer was empty")),
        value => Ok(value),
    }
}

/// Send a request answered with a list, alone or under one of `keys`, of records or of matches that hold one.
pub(super) async fn list<T: DeserializeOwned>(
    rb: reqwest::RequestBuilder,
    keys: &[&str],
) -> Result<Vec<T>> {
    rows(answer(rb).await?, keys)?
        .into_iter()
        .map(|mut row| {
            incoming(&mut row);
            for record in ["person", "worker"] {
                if let Some(record) = row.get_mut(record) {
                    incoming(record);
                }
            }
            typed(row)
        })
        .collect()
}

fn rows(value: Value, keys: &[&str]) -> Result<Vec<Value>> {
    match value {
        Value::Array(rows) => Ok(rows),
        Value::Object(mut page) => match keys.iter().find_map(|k| page.remove(*k)) {
            Some(Value::Array(rows)) => Ok(rows),
            _ => Err(Error::upstream("the answer holds no list")),
        },
        _ => Err(Error::upstream("the answer holds no list")),
    }
}

/// Send a request whose answer, if there is one, says nothing more.
pub(super) async fn done(rb: reqwest::RequestBuilder) -> Result<()> {
    answer(rb).await.map(|_| ())
}

/// The body of a merge: `kind` is `person` or `worker`. The old names of the two are sent as well.
pub(super) fn merge_body(kind: &str, source: Uuid, target: Uuid) -> Value {
    Value::Object(Map::from_iter([
        ("source_id".to_string(), json!(source)),
        ("target_id".to_string(), json!(target)),
        (format!("main_{kind}_id"), json!(target)),
        (format!("duplicate_{kind}_id"), json!(source)),
    ]))
}

pub(super) async fn merge(
    rb: reqwest::RequestBuilder,
    source: Uuid,
    target: Uuid,
) -> Result<MergeOutcome> {
    done(rb).await?;
    Ok(MergeOutcome {
        source_id: source,
        target_id: target,
    })
}

pub(super) async fn audit(rb: reqwest::RequestBuilder) -> Result<Vec<UpstreamAuditEntry>> {
    rows(answer(rb).await?, &["entries", "logs"])?
        .into_iter()
        .map(audit_entry)
        .collect()
}

/// An audit row says when in `timestamp`. What the record held before and after is not passed on, only which fields changed.
fn audit_entry(mut row: Value) -> Result<UpstreamAuditEntry> {
    let Some(entry) = row.as_object_mut() else {
        return Err(Error::upstream("an audit entry is not an object"));
    };
    if let Some(at) = entry.remove("timestamp") {
        let at = instant(&at).ok_or_else(|| Error::upstream("an audit entry has no time"))?;
        entry.insert("at".to_string(), json!(at));
    }
    let (old, new) = (entry.remove("old_values"), entry.remove("new_values"));
    if !entry.contains_key("details")
        && let Some(Value::Object(new)) = new
    {
        let changed: Vec<&String> = new
            .iter()
            .filter(|(k, v)| old.as_ref().and_then(|o| o.get(k.as_str())) != Some(*v))
            .map(|(k, _)| k)
            .collect();
        let details = json!({ "changed": changed });
        entry.insert("details".to_string(), details);
    }
    typed(row)
}

/// RFC 3339, or the services' list: year, day of the year, hour, minute, second, nanosecond, and the hours, minutes and
/// seconds of the offset.
fn instant(at: &Value) -> Option<jiff::Timestamp> {
    if let Some(at) = at.as_str() {
        return at.parse().ok();
    }
    let parts: Vec<i64> = at
        .as_array()?
        .iter()
        .map(Value::as_i64)
        .collect::<Option<_>>()?;
    let [
        year,
        day,
        hour,
        minute,
        second,
        nano,
        east_h,
        east_m,
        east_s,
    ] = parts[..]
    else {
        return None;
    };
    let span = |h: i64, m: i64, s: i64| {
        jiff::Span::new()
            .try_hours(h)
            .ok()?
            .try_minutes(m)
            .ok()?
            .try_seconds(s)
            .ok()
    };
    let start = jiff::civil::Date::new(i16::try_from(year).ok()?, 1, 1).ok()?;
    let days = jiff::Span::new().try_days(day.checked_sub(1)?).ok()?;
    let time = span(hour, minute, second)?.try_nanoseconds(nano).ok()?;
    let local = start.at(0, 0, 0, 0).checked_add(days).ok()?;
    let utc = local
        .checked_add(time)
        .ok()?
        .checked_sub(span(east_h, east_m, east_s)?)
        .ok()?;
    jiff::tz::TimeZone::UTC.to_timestamp(utc).ok()
}

/// A record as the services take it.
pub(super) fn outgoing(record: &Map<String, Value>) -> Map<String, Value> {
    let mut record = record.clone();
    if record
        .get("gender")
        .and_then(Value::as_str)
        .is_none_or(|g| g.trim().is_empty())
    {
        // RCA-DECL-1: the record does not say, and "unknown" is the services' word for that.
        record.insert("gender".to_string(), json!("unknown"));
    }
    // A name has both parts, or the service only says that the request does not fit. An empty one is refused with the
    // reason (it does not take a person who has one name).
    whole_name(
        record
            .entry("name")
            .or_insert_with(|| json!({}))
            .as_object_mut(),
    );
    for name in each(record.get_mut("additional_names")) {
        whole_name(Some(name));
    }
    for (key, uses) in USES {
        for item in each(record.get_mut(key)) {
            say_use(item, uses);
        }
        if key == "additional_names"
            && let Some(name) = record.get_mut("name").and_then(Value::as_object_mut)
        {
            say_use(name, uses);
        }
    }
    each(record.get_mut("identifiers")).for_each(say_type);
    record
}

fn whole_name(name: Option<&mut Map<String, Value>>) {
    if let Some(name) = name {
        name.entry("family").or_insert(json!(""));
        name.entry("given").or_insert(json!([]));
    }
}

/// The objects of a list.
fn each(list: Option<&mut Value>) -> impl Iterator<Item = &mut Map<String, Value>> {
    list.and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
}

/// `use` as `use_type`. One the services do not know is left out.
fn say_use(item: &mut Map<String, Value>, known: &[&str]) {
    let said = [item.remove("use"), item.remove("use_type")]
        .into_iter()
        .flatten()
        .filter_map(|u| u.as_str().map(|u| u.trim().to_ascii_lowercase()))
        .filter(|u| known.contains(&u.as_str()))
        // A retirement in either spelling wins, even over a valid current use.
        .min_by_key(|u| u != "old");
    if let Some(said) = said {
        item.insert("use_type".to_string(), json!(said));
    }
}

/// Check the systems that person-service will receive, including one supplied
/// by a type or assigner. Leave the caller's record and spelling untouched.
pub(crate) fn check_patient_identifiers(fields: &Map<String, Value>) -> Result<()> {
    let Some(Value::Array(ids)) = fields.get("identifiers") else {
        return Ok(());
    };
    let mut identifiers = Value::Array(ids.clone());
    each(Some(&mut identifiers)).for_each(say_type);
    let projected = Map::from_iter([("identifiers".into(), identifiers)]);
    crate::identifiers::check_person_identifiers(&projected)?;
    Ok(())
}

/// `type` as `identifier_type`, with a system, which has to be there. A type the services do not know is kept as the
/// system when there is no other, which is where the PAS looks for it next; or else the issuer is the system.
fn say_type(id: &mut Map<String, Value>) {
    let field = |id: &Map<String, Value>, key: &str| {
        id.get(key)
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let said = field(id, "identifier_type").or_else(|| field(id, "type"));
    id.remove("type");
    let known = said.as_deref().map(|t| match t.to_uppercase().as_str() {
        "MR" => "MRN".to_string(),
        "SS" => "SSN".to_string(),
        t => t.to_string(),
    });
    let known = known.filter(|t| TYPES.contains(&t.as_str()));
    if field(id, "system").is_none() {
        let system = said
            .filter(|t| known.is_none() && !t.eq_ignore_ascii_case("other"))
            .or_else(|| field(id, "assigner"))
            // RCA-DECL-1: nobody said who issued it. An empty system says that; one made up would not be true.
            .unwrap_or_else(String::new);
        id.insert("system".to_string(), json!(system));
    }
    // RCA-DECL-1: `OTHER` is the services' word for a type that is none of theirs.
    let kind = known.unwrap_or_else(|| "OTHER".to_string());
    id.insert("identifier_type".to_string(), json!(kind));
}

/// A record as the PAS reads it: what the services do not know is absent, not null or blank, and an identifier has its
/// `type`.
fn incoming(record: &mut Value) {
    let Some(record) = record.as_object_mut() else {
        return;
    };
    record.retain(|_, v| !v.is_null());
    for (key, _) in USES {
        for item in each(record.get_mut(key)) {
            item.retain(|_, v| !v.is_null());
        }
    }
    if let Some(name) = record.get_mut("name").and_then(Value::as_object_mut) {
        name.retain(|_, v| !v.is_null());
    }
    for id in each(record.get_mut("identifiers")) {
        let Some(kind) = id
            .get("identifier_type")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        if !kind.eq_ignore_ascii_case("other") {
            id.entry("type").or_insert(json!(kind));
        }
        // The system that `say_type` put there says nothing that the issuer does not.
        if id
            .get("system")
            .is_some_and(|s| s == "" || Some(s) == id.get("assigner"))
        {
            id.remove("system");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(record: Value) -> Value {
        Value::Object(outgoing(record.as_object().unwrap()))
    }

    fn read(mut record: Value) -> Value {
        incoming(&mut record);
        record
    }

    /// The answer of a service that says `status` and `body` to everything.
    async fn said(status: u16, body: &str) -> reqwest::RequestBuilder {
        let status = axum::http::StatusCode::from_u16(status).unwrap();
        let body = body.to_string();
        let app = axum::Router::new().fallback(move || async move { (status, body) });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        crate::tls::ensure_provider();
        reqwest::Client::new().get(format!("http://{addr}/"))
    }

    #[test]
    fn retirement_survives_conflicting_contact_fields() {
        for field in ["telecom", "addresses"] {
            for other in ["", "home", "unknown"] {
                let sent = out(json!({(field): [
                    {"use":other,"use_type":" OLD "},
                    {"use":"old","use_type":other}
                ]}));
                for item in sent[field].as_array().unwrap() {
                    assert_eq!(item["use_type"], "old");
                    assert!(item.get("use").is_none());
                }
            }
        }
    }

    #[tokio::test]
    async fn http_failure_overrides_legacy_success() {
        let body = r#"{"success":true,"data":{"id":1}}"#;
        for status in [404, 500] {
            assert!(done(said(status, body).await).await.is_err());
            assert!(one::<Value>(said(status, body).await).await.is_err());
        }
    }

    /// FND-144: a patient a hospital message registers is a record that the service takes.
    #[test]
    fn a_record_goes_out_in_the_services_words() {
        let sent = out(json!({
            "name": { "use": "Official", "family": "Doe", "given": ["Jane"] },
            "additional_names": [{ "use_type": "usual", "given": ["Marie"] }, { "use": "stage", "given": ["J"] }],
            "identifiers": [{ "use": "official", "type": "MRN", "value": "1", "assigner": "HOSP" }],
            "telecom": [{ "system": "phone", "use": "mobile", "value": "07700900001" }],
            "addresses": [{ "use": "old", "line1": "1 High St" }, { "line1": "2 High St" }],
            "note": "kept"
        }));
        assert_eq!(
            sent,
            json!({
                "name": { "use_type": "official", "family": "Doe", "given": ["Jane"] },
                "additional_names": [{ "use_type": "usual", "family": "", "given": ["Marie"] }, { "family": "", "given": ["J"] }],
                "identifiers": [{ "use_type": "official", "identifier_type": "MRN", "system": "HOSP", "value": "1", "assigner": "HOSP" }],
                "telecom": [{ "system": "phone", "use_type": "mobile", "value": "07700900001" }],
                "addresses": [{ "use_type": "old", "line1": "1 High St" }, { "line1": "2 High St" }],
                "note": "kept",
                "gender": "unknown"
            })
        );
        for (gender, want) in [
            (json!("male"), "male"),
            (json!(" "), "unknown"),
            (json!(null), "unknown"),
        ] {
            assert_eq!(out(json!({ "gender": gender }))["gender"], want);
        }
    }

    /// person-service refuses a person with one name. With both parts of the name there, it says why.
    #[test]
    fn a_name_goes_out_with_both_its_parts() {
        for (record, family, given) in [
            (json!({}), "", json!([])),
            (
                json!({ "name": { "family": "Suharto" } }),
                "Suharto",
                json!([]),
            ),
            (
                json!({ "name": { "given": ["Suharto"] } }),
                "",
                json!(["Suharto"]),
            ),
        ] {
            let sent = out(record);
            assert_eq!(
                (&sent["name"]["family"], &sent["name"]["given"]),
                (&json!(family), &given)
            );
        }
    }

    #[test]
    fn an_identifier_has_a_type_and_a_system_that_say_no_more_than_was_known() {
        for (id, kind, system) in [
            (json!({ "type": "mr", "value": "1" }), "MRN", ""),
            (json!({ "type": "SS", "value": "1" }), "SSN", ""),
            (
                json!({ "type": "ppn", "system": "urn:x", "assigner": "A" }),
                "PPN",
                "urn:x",
            ),
            (json!({ "type": "NH", "assigner": "A" }), "OTHER", "NH"),
            (
                json!({ "type": "NH", "system": "urn:oid:1.2" }),
                "OTHER",
                "urn:oid:1.2",
            ),
            (json!({ "type": "Other", "assigner": "A" }), "OTHER", "A"),
            (json!({ "value": "1", "system": " " }), "OTHER", ""),
            (
                json!({ "type": "NH", "identifier_type": "DL", "system": "s" }),
                "DL",
                "s",
            ),
        ] {
            let sent = out(json!({ "identifiers": [id] }));
            let sent = &sent["identifiers"][0];
            assert_eq!(
                (&sent["identifier_type"], &sent["system"]),
                (&json!(kind), &json!(system)),
                "{id}"
            );
            assert!(sent.get("type").is_none(), "{id}");
        }
    }

    #[test]
    fn a_record_comes_back_as_it_was_sent() {
        let kept = json!({
            "gender": "female",
            "identifiers": [
                { "type": "MRN", "value": "1", "assigner": "HOSP" },
                { "type": "MRN", "value": "2" },
                { "type": "PPN", "value": "3", "system": "urn:x" }
            ]
        });
        let back = read(out(kept.clone()));
        for (i, id) in kept["identifiers"].as_array().unwrap().iter().enumerate() {
            let mut back = back["identifiers"][i].clone();
            assert_eq!(
                back.as_object_mut().unwrap().remove("identifier_type"),
                Some(id["type"].clone())
            );
            assert_eq!(&back, id);
        }
        let again = out(read(out(kept.clone())));
        assert_eq!(again, out(kept), "a second save changes nothing");

        let read = read(json!({
            "tax_id": null,
            "name": { "use_type": null, "family": "Doe" },
            "identifiers": [{ "identifier_type": "OTHER", "system": "NH", "value": "9", "assigner": null }]
        }));
        assert_eq!(
            read,
            json!({
                "name": { "family": "Doe" },
                "identifiers": [{ "identifier_type": "OTHER", "system": "NH", "value": "9" }]
            })
        );
    }

    #[tokio::test]
    async fn both_shapes_of_an_answer_are_read() {
        let id = Uuid::new_v4();
        let person = json!({ "id": id, "tax_id": null });
        for body in [
            person.clone(),
            json!({ "success": true, "data": person, "error": null }),
        ] {
            let got: Value = one(said(200, &body.to_string()).await).await.unwrap();
            assert_eq!(got, json!({ "id": id }));
            let got = as_sent(said(200, &body.to_string()).await).await.unwrap();
            assert_eq!(got, person, "a copy is passed on as it is");
        }
        for body in [
            json!([person]),
            json!({ "persons": [person], "total": 1, "query": "x" }),
            json!({ "success": true, "data": [person] }),
        ] {
            let got: Vec<Value> = list(said(200, &body.to_string()).await, &["persons"])
                .await
                .unwrap();
            assert_eq!(got, [json!({ "id": id })]);
        }
        let matches = json!({ "has_duplicates": true, "potential_matches": [{ "person": person, "score": 0.9 }] });
        let got: Vec<Value> = list(
            said(200, &matches.to_string()).await,
            &["matches", "potential_matches"],
        )
        .await
        .unwrap();
        assert_eq!(got, [json!({ "person": { "id": id }, "score": 0.9 })]);
        done(said(204, "").await).await.unwrap();
        // A page from something in between is not the service saying that it did it.
        assert!(done(said(200, "<html>").await).await.is_err());
        for body in ["", "null", "not json", r#"{"success":true,"data":null}"#] {
            let got: Result<Value> = one(said(200, body).await).await;
            assert!(matches!(got, Err(Error::Upstream(_))), "{body:?}");
            assert!(as_sent(said(200, body).await).await.is_err(), "{body:?}");
        }
        for body in [r#"{"total":0}"#, r#"{"persons":{}}"#, "3"] {
            let got: Result<Vec<Value>> = list(said(200, body).await, &["persons"]).await;
            assert!(matches!(got, Err(Error::Upstream(_))), "{body}");
        }
    }

    #[tokio::test]
    async fn a_problem_is_told_in_its_own_words_and_without_the_people_in_it() {
        let problem = json!({
            "type": "about:blank", "title": "Conflict", "code": "duplicate_detected", "detail": "Review matches",
            "errors": { "potential_matches": [{ "person": { "name": { "family": "Secret" } } }] }
        })
        .to_string();
        for (status, want) in [
            (404, Error::NotFound(String::new())),
            (400, Error::Validation(String::new())),
            (422, Error::Validation(String::new())),
            (409, Error::Conflict(String::new())),
            (403, Error::Upstream(String::new())),
            (500, Error::Upstream(String::new())),
        ] {
            let got = done(said(status, &problem).await).await.unwrap_err();
            assert_eq!(
                std::mem::discriminant(&got),
                std::mem::discriminant(&want),
                "{status}"
            );
            let got = format!("{got:?}");
            assert!(
                got.contains("upstream duplicate_detected: Review matches"),
                "{got}"
            );
            assert!(!got.contains("Secret"), "{got}");
        }
        // Something else answered: a 404 from it does not say that the person is not there.
        for body in [
            "<html>",
            r#"{"title":"Not Found"}"#,
            r#"{"success":false}"#,
            r#"{"success":false,"error":{}}"#,
        ] {
            let got = done(said(404, body).await).await.unwrap_err();
            assert!(matches!(got, Error::Upstream(_)), "{body}: {got:?}");
        }
        let title = r#"{"title":"Not Found","code":"not_found"}"#;
        let got = done(said(404, title).await).await.unwrap_err();
        assert!(matches!(got, Error::NotFound(m) if m == "upstream not_found: Not Found"));
        // A record that cannot be read is not quoted.
        let got: Result<crate::upstream::Person> = one(said(200, r#"{"id":"Secret"}"#).await).await;
        let got = format!("{:?}", got.unwrap_err());
        assert!(!got.contains("Secret"), "{got}");
    }

    #[test]
    fn a_merge_says_which_record_stays_in_both_vocabularies() {
        let (gone, stays) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(
            merge_body("person", gone, stays),
            json!({ "source_id": gone, "target_id": stays, "main_person_id": stays, "duplicate_person_id": gone })
        );
        assert_eq!(
            merge_body("worker", gone, stays)["main_worker_id"],
            json!(stays)
        );
    }

    #[test]
    fn an_audit_entry_says_when_who_and_which_fields() {
        let id = Uuid::new_v4();
        let row = |at: Value| {
            audit_entry(json!({
                "id": id, "timestamp": at, "user_id": "alice", "action": "UPDATE",
                "old_values": { "gender": "male", "name": { "family": "Secret" } },
                "new_values": { "gender": "male", "name": { "family": "Hidden" }, "tax_id": "9" }
            }))
        };
        let got = row(json!([2026, 359, 18, 49, 24, 685_580_000, 0, 0, 0])).unwrap();
        assert_eq!(got.at.to_string(), "2026-12-25T18:49:24.68558Z");
        assert_eq!(
            (got.action.as_str(), got.user_id.as_deref()),
            ("UPDATE", Some("alice"))
        );
        assert_eq!(got.details, json!({ "changed": ["name", "tax_id"] }));
        // The first day of the year, and an offset east of Greenwich.
        let got = row(json!([2026, 1, 0, 30, 0, 0, 1, 0, 0])).unwrap();
        assert_eq!(got.at.to_string(), "2025-12-31T23:30:00Z");
        let got = row(json!("2026-01-01T00:00:00Z")).unwrap();
        assert_eq!(got.at.to_string(), "2026-01-01T00:00:00Z");
        for at in [
            json!([2026, 1]),
            json!("soon"),
            json!(5),
            json!([2026, 1, 0, 0, 0, 0, 0, 0, "x"]),
        ] {
            assert!(row(at.clone()).is_err(), "{at}");
        }
        let old = json!({ "id": id, "at": "2026-01-01T00:00:00Z", "action": "read", "user_id": null, "details": { "a": 1 } });
        assert_eq!(audit_entry(old).unwrap().details, json!({ "a": 1 }));
    }
}
