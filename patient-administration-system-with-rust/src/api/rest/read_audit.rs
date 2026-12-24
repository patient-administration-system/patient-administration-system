//! Who read a patient's records (NEW-9). Until now only changes were audited.
//!
//! A successful `GET` of `/api/patients/{id}` or anything under it, or of `/fhir/Patient/{id}`, writes one
//! `read` row to `audit_log` for that patient, with the route (never the query string, which can carry
//! names and dates) and the status in `context`. A failed read writes nothing. If the row cannot be written, or a
//! patient's route was answered and the id in it cannot be read, the read is refused rather than served unrecorded.
//!
//! **Searches and batch reads (OFH-2).** A successful `GET` of `/api/patients/search`, `/api/patients`,
//! `/fhir/Patient`, `/fhir/Flag` or `/api/reasonable-adjustments/for-appointments` writes one `read` row of
//! entity type `patient_search` (entity id the nil UUID, because no one patient is named) whose context is
//! the route, the status and the *names* of the query parameters, sorted. Never the values, which carry
//! names, dates and ids. The context also says how many records came back (`returned`), read from the body:
//! the envelope's `meta.returned` or `data`, a FHIR Bundle's `entry`, or a bare array.
//!
//! **Lists and exports of people (OFH-2).** Any other successful response that lists people says so with a
//! [`PeopleListed`] response extension, and writes the same `patient_search` row with its count. The list
//! helpers set it on every list whose rows carry a `person_id` (`handlers::ok_json_page`), so a new list is
//! covered without being named here; the patient exports set it with the records they hold, or no count
//! for XML, whose shape is the person-service's. A list of rows with no `person_id`, or a report of counts,
//! writes nothing. Any other JSON answer under `/api` is looked into for a `person_id` at any depth
//! ([`people_within`]), so the people inside a ward's overview or a slot's attendees are counted too.
//!
//! **Other FHIR reads.** Any other successful `GET` under `/fhir` (not the bulk export, which is pseudonymised and
//! audits itself) is recorded by the `Patient/<uuid>` references in its body ([`people_in_fhir`]): one resource
//! about one patient as a read of that patient, a Bundle that names anyone as a `patient_search` with its count.
//! The retention is in `governance/retention-schedule.md`.

use axum::{
    body::Body,
    extract::{FromRequestParts, MatchedPath, RawPathParams, Request, State},
    http::Method,
    middleware::Next,
    response::{IntoResponse, Response},
};
use patient_administration_system_domain::jsonx::at as json_at;
use uuid::Uuid;

use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::handlers::{error_to_response, request_audit_ctx};
use crate::db::repositories::audit::AuditLogRepository;

/// Whom a read of one patient's own route is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatientNamed {
    One(Uuid),
    /// The route has a place for the patient, and what is in it is not an id.
    Unreadable,
}

/// The patient a read names, from the route it matched (`/api/patients/{id}/letters`) and that route's first
/// parameter as the handler gets it, or `None` when the route is not a single patient's. The parameter and not the
/// raw path, in which an id can be written in ways only the handler would understand (FND-14). Pure, so the rule is
/// tested without a database.
pub fn patient_read_target(
    method: &Method,
    route: &str,
    first_param: Option<&str>,
) -> Option<PatientNamed> {
    if method != Method::GET && method != Method::HEAD {
        return None;
    }
    [
        "/api/patients/{",
        "/api/proxy/patients/{",
        "/fhir/Patient/{",
    ]
    .iter()
    .any(|p| route.starts_with(p))
    .then(|| {
        first_param
            .and_then(|id| Uuid::parse_str(id).ok())
            .map_or(PatientNamed::Unreadable, PatientNamed::One)
    })
}

/// The route a request matched and its first path parameter, decoded, exactly as the handler will get them. A request
/// that matched no route has only its path.
async fn matched(parts: &mut axum::http::request::Parts) -> (String, Option<String>) {
    let route = parts.extensions.get::<MatchedPath>().map_or_else(
        || redact_path_uuids(parts.uri.path()),
        |m| m.as_str().to_string(),
    );
    let first = RawPathParams::from_request_parts(parts, &())
        .await
        .ok()
        .and_then(|p| p.iter().next().map(|(_, value)| value.to_string()));
    (route, first)
}

/// A response that names one patient (`person_id`) on a non-`/api/patients/{id}` GET route (e.g.
/// `/api/appointments/{id}`, `/api/encounters/{id}`, `/api/referrals/{id}`), so single-record reads are
/// audited under that patient (FR-190 / FR-196).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatientRead(pub Uuid);

/// `Some(id)` when `value` is a JSON object carrying a valid `person_id` UUID.
pub fn person_in(value: &serde_json::Value) -> Option<Uuid> {
    value
        .as_object()?
        .get("person_id")?
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
}

/// Replace UUID path segments with `{id}` so single-record read audit routes stay template-shaped.
pub fn redact_path_uuids(path: &str) -> String {
    path.split('/')
        .map(|seg| {
            if Uuid::parse_str(seg).is_ok() {
                "{id}"
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A response that lists people, and how many when that is known (OFH-2). The audit middleware writes one
/// `patient_search` row for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeopleListed(pub Option<usize>);

/// `Some(n)` when `rows` is an array of `n` rows of which at least one names a person (`person_id`).
pub fn people_in(rows: &serde_json::Value) -> Option<usize> {
    let rows = rows.as_array()?;
    rows.iter()
        .any(|r| r.get("person_id").is_some_and(|v| !v.is_null()))
        .then_some(rows.len())
}

/// How many records a search answered with: the envelope's `meta.returned` or `data`, a FHIR Bundle's
/// `entry`, or a bare array. `None` when the body is none of these.
pub fn records_in(body: &[u8]) -> Option<usize> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    if let Some(n) = json_at(json_at(&v, "meta"), "returned").as_u64() {
        return usize::try_from(n).ok();
    }
    if let Some(rows) = json_at(&v, "data").as_array() {
        return Some(rows.len());
    }
    if json_at(&v, "resourceType") == "Bundle" {
        return Some(json_at(&v, "entry").as_array().map_or(0, Vec::len));
    }
    v.as_array().map(Vec::len)
}

/// Who an answer is about: the patients a FHIR body refers to, or those a body of the REST API names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FhirPeople {
    /// One resource, about this patient: its `subject` or `beneficiary`, else the only patient it names.
    One(Uuid),
    /// A Bundle with this many entries, at least one of them about a patient; or one resource about several.
    Listed(usize),
}

/// The patients a FHIR body refers to, as `Patient/<uuid>` references anywhere in it (`subject`, `beneficiary`,
/// `participant.actor` …), so a new FHIR read is covered with no list of routes. `None` when it names nobody.
pub fn people_in_fhir(body: &[u8]) -> Option<FhirPeople> {
    fn collect(v: &serde_json::Value, found: &mut std::collections::BTreeSet<Uuid>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(id) = m
                    .get("reference")
                    .and_then(|r| r.as_str())
                    .and_then(|r| r.strip_prefix("Patient/"))
                    .and_then(|id| Uuid::parse_str(id).ok())
                {
                    found.insert(id);
                }
                m.values().for_each(|v| collect(v, found));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|v| collect(v, found)),
            _ => {}
        }
    }
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let mut found = std::collections::BTreeSet::new();
    collect(&v, &mut found);
    let first = *found.first()?;
    if json_at(&v, "resourceType") == "Bundle" {
        return Some(FhirPeople::Listed(
            json_at(&v, "entry").as_array().map_or(0, Vec::len),
        ));
    }
    let about = ["subject", "beneficiary"].iter().find_map(|field| {
        json_at(json_at(&v, field), "reference")
            .as_str()
            .and_then(|r| r.strip_prefix("Patient/"))
            .and_then(|id| Uuid::parse_str(id).ok())
    });
    Some(match about {
        Some(patient) => FhirPeople::One(patient),
        None if found.len() == 1 => FhirPeople::One(first),
        None => FhirPeople::Listed(1),
    })
}

/// Whom an answer of the REST API is about, by the `person_id`s anywhere in its `data`. `None` when there are none.
pub fn people_within(body: &[u8]) -> Option<FhirPeople> {
    fn collect(v: &serde_json::Value, found: &mut std::collections::BTreeSet<Uuid>) {
        match v {
            serde_json::Value::Object(m) => {
                found.extend(person_in(v));
                m.values().for_each(|v| collect(v, found));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|v| collect(v, found)),
            _ => {}
        }
    }
    // Most answers name nobody; only one that says so is taken apart.
    if !body
        .windows(NAMES_A_PERSON.len())
        .any(|w| w == NAMES_A_PERSON)
    {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let data = v.get("data").unwrap_or(&v);
    let mut found = std::collections::BTreeSet::new();
    collect(data, &mut found);
    if found.is_empty() {
        return None;
    }
    Some(match (person_in(data), data.as_array()) {
        (Some(patient), _) => FhirPeople::One(patient),
        (None, Some(rows)) => FhirPeople::Listed(rows.len()),
        (None, None) => FhirPeople::Listed(found.len()),
    })
}

const NAMES_A_PERSON: &[u8] = b"\"person_id\"";

/// Whether a read's body must be looked at to learn whom it is about: any FHIR read but the bulk export, whose
/// files are pseudonymised and which audits itself (OEMR-7).
fn fhir_read(method: &Method, path: &str) -> bool {
    (method == Method::GET || method == Method::HEAD)
        && path.starts_with("/fhir/")
        && !path.starts_with("/fhir/$export")
}

/// Is this a JSON answer of the REST API, whose body can say whom it is about? The query of what one account did is not
/// looked into: it writes a row of its own that says more.
fn json_from_api(path: &str, res: &Response) -> bool {
    path.starts_with("/api/")
        && path != "/api/audit/actor"
        && res
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("application/json"))
}

/// The response with its body read, and the body, or the refusal when it cannot be read.
async fn with_body(res: Response) -> Result<(Response, axum::body::Bytes), Response> {
    let (parts, body) = res.into_parts();
    match axum::body::to_bytes(body, MAX_COUNTED_BODY).await {
        Ok(bytes) => Ok((
            Response::from_parts(parts, Body::from(bytes.clone())),
            bytes,
        )),
        Err(e) => {
            tracing::error!(error = %e, "a body could not be read to record whom it is about");
            Err(
                error_to_response(Error::internal("the read could not be recorded"))
                    .into_response(),
            )
        }
    }
}

/// The largest body read to count its records or learn whom it is about. A bigger one is refused: no list of this service
/// is that long, and the exports, which are, are not JSON lists.
const MAX_COUNTED_BODY: usize = 32 * 1024 * 1024;

/// The routes that read many patients' data at once, by exact path (OFH-2).
const SEARCH_ROUTES: [&str; 5] = [
    "/api/patients/search",
    "/api/patients",
    "/fhir/Patient",
    "/fhir/Flag",
    "/api/reasonable-adjustments/for-appointments",
];

/// For a search or batch read: the route and the sorted, de-duplicated names of its query parameters
/// (never the values). `None` for any other request. Pure, so it is tested without a database.
pub fn search_read_target(
    method: &Method,
    path: &str,
    query: Option<&str>,
) -> Option<(String, Vec<String>)> {
    if method != Method::GET && method != Method::HEAD {
        return None;
    }
    if !SEARCH_ROUTES.contains(&path) {
        return None;
    }
    Some((path.to_string(), query_names(query)))
}

/// The sorted, de-duplicated names of a query's parameters, never their values.
fn query_names(query: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = query
        // RCA-DECL-1: no query string has no parameter names.
        .unwrap_or("")
        .split('&')
        .filter_map(|pair| pair.split('=').next())
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Record the read when it succeeded; refuse the response if the record cannot be written.
pub async fn read_audit_middleware(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let is_read = req.method() == Method::GET || req.method() == Method::HEAD;
    let (mut parts, body) = req.into_parts();
    let (route, first_param) = matched(&mut parts).await;
    let req = Request::from_parts(parts, body);
    let target = patient_read_target(req.method(), &route, first_param.as_deref());
    let search = search_read_target(req.method(), req.uri().path(), req.uri().query());
    let fhir = fhir_read(req.method(), req.uri().path());
    let path = req.uri().path().to_string();
    let ctx = request_audit_ctx(req.headers());
    let names = query_names(req.uri().query());
    let res = next.run(req).await;
    if !res.status().is_success() {
        return res;
    }
    let status = res.status().as_u16();
    let target = match target {
        Some(PatientNamed::Unreadable) => {
            tracing::error!(
                route,
                "a patient's record was read by an id that cannot be recorded; read refused"
            );
            return error_to_response(Error::internal("the read could not be recorded"))
                .into_response();
        }
        Some(PatientNamed::One(patient)) => Some(patient),
        None => None,
    };
    let mut listed = res.extensions().get::<PeopleListed>().copied();
    let mut single_patient = is_read
        .then(|| res.extensions().get::<PatientRead>().copied())
        .flatten();
    let mut res = res;
    let unmarked = target.is_none() && search.is_none();
    let look = fhir
        || is_read && listed.is_none() && single_patient.is_none() && json_from_api(&path, &res);
    if look && unmarked {
        let (again, bytes) = match with_body(res).await {
            Ok(r) => r,
            Err(refusal) => return refusal,
        };
        res = again;
        let people = if fhir {
            people_in_fhir(&bytes)
        } else {
            people_within(&bytes)
        };
        match people {
            Some(FhirPeople::One(patient)) => single_patient = Some(PatientRead(patient)),
            Some(FhirPeople::Listed(n)) => listed = Some(PeopleListed(Some(n))),
            None => {}
        }
    }
    let (res, entity_type, entity_id, context) = match (target, search, listed, single_patient) {
        (Some(patient), _, _, _) => (
            res,
            "patient",
            patient,
            serde_json::json!({ "route": route, "status": status }),
        ),
        (None, Some((route, params)), _, _) => {
            // The count is in the body, so read it and put it back.
            let (res, bytes) = match with_body(res).await {
                Ok(r) => r,
                Err(refusal) => return refusal,
            };
            let returned = records_in(&bytes);
            (
                res,
                "patient_search",
                Uuid::nil(),
                serde_json::json!({
                    "route": route,
                    "status": status,
                    "query_params": params,
                    "returned": returned,
                }),
            )
        }
        (None, None, Some(PeopleListed(returned)), _) => (
            res,
            "patient_search",
            Uuid::nil(),
            serde_json::json!({
                "route": route,
                "status": status,
                "query_params": names,
                "returned": returned,
            }),
        ),
        (None, None, None, Some(PatientRead(patient))) => (
            res,
            "patient",
            patient,
            serde_json::json!({ "route": route, "status": status }),
        ),
        (None, None, None, None) => return res,
    };
    let logged = AuditLogRepository::log_with(
        &state.db,
        entity_type,
        entity_id,
        "read",
        None,
        None,
        None,
        Some(context),
        &ctx,
    )
    .await;
    match logged {
        Ok(()) => res,
        Err(e) => {
            tracing::error!(error = %e, "read audit row could not be written; read refused");
            error_to_response(Error::internal("the read could not be recorded")).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b5a3c1e-2f4d-4a6b-8c7d-9e0f1a2b3c4d";

    /// OFH-2: what cannot be read to say whom it is about is not shown, and one byte less is.
    #[tokio::test]
    async fn an_answer_too_long_to_look_into_is_refused() {
        let of = |n: usize| Response::new(Body::from(vec![b' '; n]));
        assert_eq!(MAX_COUNTED_BODY, 33_554_432, "32 MiB");
        let (_, bytes) = with_body(of(MAX_COUNTED_BODY)).await.unwrap();
        assert_eq!(bytes.len(), MAX_COUNTED_BODY);
        let refused = with_body(of(MAX_COUNTED_BODY + 1)).await.unwrap_err();
        assert!(refused.status().is_server_error());
        let (_, said) = with_body(refused).await.unwrap();
        let said = String::from_utf8(said.to_vec()).unwrap();
        assert!(!said.contains("   "), "none of it is given out: {said}");
    }

    #[test]
    fn a_get_under_one_patient_is_a_read_of_that_patient() {
        let t = |route: &str, id: &str| patient_read_target(&Method::GET, route, Some(id));
        let one = Some(PatientNamed::One(Uuid::parse_str(ID).unwrap()));
        for route in [
            "/api/patients/{id}",
            "/api/patients/{id}/appointments",
            "/api/proxy/patients/{id}/appointments",
            "/fhir/Patient/{id}",
        ] {
            assert_eq!(t(route, ID), one, "{route}");
            assert_eq!(t(route, "abc"), Some(PatientNamed::Unreadable), "{route}");
            assert_eq!(
                patient_read_target(&Method::GET, route, None),
                Some(PatientNamed::Unreadable)
            );
        }
    }

    /// FND-31: only the rows of a list were looked at, so people one level down were read unrecorded.
    #[test]
    fn people_are_found_at_any_depth_of_an_answer() {
        let one = Uuid::parse_str(ID).unwrap();
        for (body, want) in [
            (
                format!(r#"{{"data":{{"person_id":"{ID}"}}}}"#),
                Some(FhirPeople::One(one)),
            ),
            (
                format!(r#"{{"data":{{"slot":1,"attendees":[{{"person_id":"{ID}"}}]}}}}"#),
                Some(FhirPeople::Listed(1)),
            ),
            (
                format!(r#"{{"data":[{{"entry":{{"person_id":"{ID}"}}}},{{"entry":null}}]}}"#),
                Some(FhirPeople::Listed(2)),
            ),
            (r#"{"data":[{"person_id":null}]}"#.to_string(), None),
            (r#"{"data":{"beds":3}}"#.to_string(), None),
            ("person_id".to_string(), None),
        ] {
            assert_eq!(people_within(body.as_bytes()), want, "{body}");
        }
    }

    #[test]
    fn a_search_records_the_parameter_names_and_never_the_values() {
        let t = |p: &str, q: Option<&str>| search_read_target(&Method::GET, p, q);
        let (route, names) = t(
            "/api/patients/search",
            Some("family=Jones&dob=1980-01-02&family=Smith&"),
        )
        .unwrap();
        assert_eq!(route, "/api/patients/search");
        assert_eq!(names, vec!["dob", "family"]);
        assert!(!format!("{names:?}").contains("Jones"));
        assert_eq!(t("/fhir/Flag", None).unwrap().1, Vec::<String>::new());
        assert!(t("/api/patients/export.json", None).is_none());
        assert!(t(&format!("/api/patients/{ID}"), None).is_none());
        assert!(search_read_target(&Method::POST, "/api/patients/search", None).is_none());
    }

    #[test]
    fn a_list_names_people_only_when_its_rows_carry_a_person_id() {
        use serde_json::json;
        assert_eq!(
            people_in(&json!([{ "person_id": ID }, { "person_id": null }])),
            Some(2)
        );
        assert_eq!(
            people_in(&json!([{ "id": ID, "name": "a template" }])),
            None
        );
        assert_eq!(people_in(&json!([{ "person_id": null }])), None);
        assert_eq!(people_in(&json!([])), None);
        assert_eq!(people_in(&json!({ "person_id": ID })), None);
    }

    #[test]
    fn a_fhir_body_says_whom_it_is_about() {
        use serde_json::json;
        let other = "1b5a3c1e-2f4d-4a6b-8c7d-9e0f1a2b3c4d";
        let of = |v: serde_json::Value| people_in_fhir(v.to_string().as_bytes());
        let patient = |id: &str| json!({ "reference": format!("Patient/{id}") });
        let one = Some(FhirPeople::One(Uuid::parse_str(ID).unwrap()));
        assert_eq!(
            of(json!({ "resourceType": "Encounter", "subject": patient(ID) })),
            one
        );
        // The same patient named twice is one patient; a practitioner is not one.
        assert_eq!(
            of(json!({
                "resourceType": "Appointment",
                "subject": patient(ID),
                "participant": [{ "actor": patient(ID) }, { "actor": { "reference": format!("Practitioner/{other}") } }],
            })),
            one
        );
        // With no subject it is about the only patient it names.
        assert_eq!(
            of(json!({
                "resourceType": "Appointment",
                "participant": [{ "actor": patient(ID) }, { "actor": { "reference": format!("Practitioner/{other}") } }],
            })),
            one
        );
        // A coverage is about its beneficiary, whoever pays for it.
        assert_eq!(
            of(
                json!({ "resourceType": "Coverage", "beneficiary": patient(ID), "subscriber": patient(other) })
            ),
            one
        );
        assert_eq!(
            of(
                json!({ "resourceType": "Appointment", "participant": [{ "actor": patient(ID) }, { "actor": patient(other) }] })
            ),
            Some(FhirPeople::Listed(1))
        );
        // A Bundle is a list however many people are in it, counted by its entries.
        assert_eq!(
            of(
                json!({ "resourceType": "Bundle", "entry": [{ "resource": { "subject": patient(ID) } }, {}] })
            ),
            Some(FhirPeople::Listed(2))
        );
        for nobody in [
            json!({ "resourceType": "Bundle", "entry": [] }),
            json!({ "resourceType": "Slot", "schedule": { "reference": format!("Schedule/{ID}") } }),
            json!({ "resourceType": "Encounter", "subject": { "reference": "Patient/unknown" } }),
        ] {
            assert_eq!(of(nobody.clone()), None, "{nobody}");
        }
        assert_eq!(people_in_fhir(b"not json"), None);
    }

    #[test]
    fn only_fhir_reads_outside_the_bulk_export_are_looked_into() {
        assert!(fhir_read(&Method::GET, "/fhir/Encounter"));
        assert!(fhir_read(&Method::GET, &format!("/fhir/r4/Encounter/{ID}")));
        assert!(!fhir_read(&Method::POST, "/fhir/r4/Appointment/$find"));
        assert!(!fhir_read(
            &Method::GET,
            &format!("/fhir/$export-file/{ID}/1")
        ));
        assert!(!fhir_read(&Method::GET, "/api/appointments"));
    }

    #[test]
    fn only_json_of_the_rest_api_is_looked_into() {
        let answer = |content_type: Option<&str>| {
            let mut res = Response::new(Body::empty());
            if let Some(t) = content_type {
                res.headers_mut()
                    .insert(axum::http::header::CONTENT_TYPE, t.parse().unwrap());
            }
            res
        };
        let json = answer(Some("application/json; charset=utf-8"));
        assert!(json_from_api("/api/appointments/1", &json));
        assert!(!json_from_api("/swagger-ui/openapi.json", &json));
        assert!(!json_from_api("/api/audit/actor", &json));
        assert!(!json_from_api(
            "/api/patients/export.csv",
            &answer(Some("text/csv"))
        ));
        assert!(!json_from_api("/api/appointments/1", &answer(None)));
    }

    #[test]
    fn a_search_is_counted_from_its_body() {
        let n = |b: &str| records_in(b.as_bytes());
        assert_eq!(n(r#"{"data":[1,2,3],"meta":{"returned":2}}"#), Some(2));
        assert_eq!(n(r#"{"success":true,"data":[1,2,3]}"#), Some(3));
        assert_eq!(n(r#"{"resourceType":"Bundle","entry":[{},{}]}"#), Some(2));
        assert_eq!(n(r#"{"resourceType":"Bundle","total":0}"#), Some(0));
        assert_eq!(n("[1]"), Some(1));
        assert_eq!(n("<xml/>"), None);
        assert_eq!(n(r#"{"data":{"one":1}}"#), None);
    }

    #[test]
    fn searches_lists_writes_and_other_paths_are_not() {
        let read = |m: Method, route: &str| patient_read_target(&m, route, Some(ID));
        for route in [
            "/api/patients/search",
            "/api/patients",
            "/api/patients/export.json",
            "/fhir/Patient",
            "/api/practitioners/{id}",
        ] {
            assert_eq!(read(Method::GET, route), None, "{route}");
        }
        assert_eq!(read(Method::POST, "/api/patients/{id}/pifu"), None);
        assert_eq!(read(Method::PUT, "/fhir/Patient/{id}"), None);
    }

    #[test]
    fn single_record_patient_reads_extract_person_id_and_redact_route_uuids() {
        use serde_json::json;
        assert_eq!(
            person_in(&json!({ "id": ID, "person_id": ID })).map(|u| u.to_string()),
            Some(ID.to_string())
        );
        assert_eq!(person_in(&json!({ "person_id": "not-a-uuid" })), None);
        assert_eq!(person_in(&json!([{ "person_id": ID }])), None);
        assert_eq!(
            redact_path_uuids(&format!("/api/appointments/{ID}")),
            "/api/appointments/{id}"
        );
    }
}
