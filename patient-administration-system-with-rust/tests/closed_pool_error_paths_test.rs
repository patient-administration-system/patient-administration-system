//! Resilience & error-path coverage test: verifies that every REST and FHIR route returns a
//! safe, structured RFC 9457 / OperationOutcome error response (never a panic, never leaked SQL
//! or connection strings) when the database pool is unavailable.
//!
//! Runs with a closed lazy `PgPool` — zero network I/O and zero live PostgreSQL needed.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use patient_administration_system::api::fhir::fhir_router;
use patient_administration_system::api::rest::{AppState, router};
use patient_administration_system::streaming::InMemoryEventPublisher;
use patient_administration_system::upstream::{StubPersonClient, StubWorkerClient};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

async fn closed_state(with_upstreams: bool) -> AppState {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://pas:secret_pw@localhost:5432/pas")
        .expect("lazy pool");
    pool.close().await;
    let state = AppState::new(pool, Arc::new(InMemoryEventPublisher::new()));
    if with_upstreams {
        state
            .with_person_client(Arc::new(StubPersonClient::new()))
            .with_worker_client(Arc::new(StubWorkerClient::new()))
    } else {
        state
    }
}

/// The day this many days from now, as `YYYY-MM-DD`. A fixed date is refused as past once it has gone by, before the
/// request reaches the closed database (FND-76).
fn day_from_now(days: i64) -> String {
    (jiff::Timestamp::now() + jiff::SignedDuration::from_hours(24 * days))
        .strftime("%Y-%m-%d")
        .to_string()
}

/// Sends a request. `IN_30_DAYS` and `IN_36_DAYS` in the body stand for dates that far ahead.
async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<&str>,
    if_match: bool,
) -> (StatusCode, String) {
    // A link's token is 64 characters; a shorter one is refused without a look in the database.
    let token = "ab".repeat(32);
    let uri = &*uri.replace("TOKEN", &token);
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-user-id", "Nurse Test")
        .header("prefer", "respond-async");
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    if if_match {
        builder = builder.header("if-match", "\"2026-06-01T12:00:00Z\"");
    }
    let body = body
        .unwrap_or("")
        .replace("IN_30_DAYS", &day_from_now(30))
        .replace("IN_36_DAYS", &day_from_now(36))
        .replace("TOKEN", &token);
    let req = builder.body(Body::from(body)).expect("build request");
    let resp = app.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let kind = resp.headers().get("content-type").cloned();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let kind = kind.as_ref().map_or("", |k| k.to_str().unwrap());
    if let Some(wrong) = unsafe_answer(uri, status, kind, &text) {
        panic!("{uri}: {wrong}: {status} {kind} {text}");
    }
    (status, text)
}

/// What a caller is told of a fault on our side: what kind it is, and a reference to look up in the log.
fn is_a_reference(text: &str) -> bool {
    let kinds = ["Database", "Configuration", "Internal", "Upstream service"];
    kinds.iter().any(|kind| {
        text.strip_prefix(&format!("{kind} error (reference "))
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|r| r.len() == 8 && r.chars().all(|c| c.is_ascii_hexdigit()))
    })
}

/// Why an answer is not one to give a caller (NFR-18), or `None`. A refusal is an RFC 9457 problem or a FHIR
/// OperationOutcome, and a fault on our side says no more than a fixed text or a reference.
fn unsafe_answer(uri: &str, status: StatusCode, kind: &str, text: &str) -> Option<String> {
    let refused = status.is_client_error() || status.is_server_error();
    for raw in [
        "secret_pw",
        "SELECT ",
        "INSERT ",
        "closed pool",
        "sqlx",
        "panicked",
    ] {
        // The metrics explain that a job can be counted as panicked.
        if text.contains(raw) && !(raw == "panicked" && kind.starts_with("text/plain; version=")) {
            return Some(format!("says {raw:?}"));
        }
    }
    if !refused {
        return None;
    }
    let Ok(body) = serde_json::from_str::<serde_json::Value>(text) else {
        return Some("is not JSON".into());
    };
    let detail = if uri.starts_with("/fhir") {
        if body["resourceType"] != "OperationOutcome" || !kind.starts_with("application/fhir+json")
        {
            return Some("is not an OperationOutcome".into());
        }
        body["issue"][0]["diagnostics"].as_str()
    } else {
        if body["status"] != status.as_u16() || !kind.starts_with("application/problem+json") {
            return Some("is not a problem that names its status".into());
        }
        body["detail"].as_str()
    };
    let fixed = [
        "the request could not be completed",
        "the resource could not be read",
        "the export could not be served",
        "bulk export is not configured: PAS_EXPORT_KEY is not set",
    ];
    match detail {
        None | Some("") => Some("gives no reason".into()),
        Some(d) if status.is_server_error() && !fixed.contains(&d) && !is_a_reference(d) => {
            Some("says more than a reference".into())
        }
        Some(_) => None,
    }
}

/// What a route needs in its query before it reads anything. `ID` stands for an id.
const QUERIES: &[(&str, &str)] = &[
    ("/api/analytics/appointment-outcomes", "group_by=specialty"),
    ("/api/analytics/refill-rates", "group_by=specialty"),
    (
        "/api/appointments",
        "from=2026-06-01T00:00:00Z&to=2026-06-07T00:00:00Z",
    ),
    ("/api/audit/actor", "user_id=someone"),
    ("/api/audit/entity", "entity_type=appointment&entity_id=ID"),
    ("/api/capacity/report", "service_type=cardiology"),
    ("/api/identity-proofings/{subject}/check", "person_id=ID"),
    ("/api/noshow/for-appointments", "ids=ID"),
    ("/api/patients/search", "q=smith"),
    ("/api/practitioners/search", "q=smith"),
    (
        "/api/proxy/patients/{id}/appointments",
        "proxy_person_id=ID",
    ),
    ("/api/reasonable-adjustments/for-appointments", "ids=ID"),
    ("/api/rtt", "updated_since=2026-06-01T00:00:00Z"),
    ("/api/suspicions/report", "from=2026-06-01&to=2026-06-07"),
    ("/api/waitlist", "service=cardiology"),
    ("/fhir/Appointment", "_lastUpdated=ge2026-11-01T00:00:00Z"),
    ("/fhir/Coverage", "_lastUpdated=ge2026-11-01T00:00:00Z"),
    ("/fhir/Encounter", "_lastUpdated=ge2026-11-01T00:00:00Z"),
    ("/fhir/Flag", "patient=Patient/ID"),
    ("/fhir/Observation", "encounter=Encounter/ID"),
];

/// Those that answer something else, because they do not need the database.
const NO_DATABASE: &[(&str, u16)] = &[
    ("/fhir/$export", 503),      // no key is set in this test
    ("/api/health", 200),        // says that the database is unreachable
    ("/api/admin/metrics", 200), // says `pas_database_up 0`
    // Constants of this program.
    ("/api/identifier-schemes", 200),
    ("/api/noshow/model-card", 200),
    ("/api/reasonable-adjustments/codes", 200),
    ("/api/suspicion-profile", 200),
    ("/fhir/SubscriptionTopic", 200),
    ("/fhir/metadata", 200),
    ("/fhir/r4/metadata", 200),
    // The stand-ins for person-service and worker-service, which know nobody.
    ("/api/patients/{id}", 404),
    ("/api/patients/{id}/export", 404),
    ("/api/patients/{id}/masked", 404),
    ("/api/practitioners", 200),
    ("/api/practitioners/search", 200),
    ("/api/practitioners/{id}", 404),
    ("/api/practitioners/{id}/audit", 200),
    ("/api/practitioners/{id}/export", 404),
    ("/api/practitioners/{id}/masked", 404),
    ("/fhir/Patient/{id}", 404),
    ("/fhir/Practitioner/{id}", 404),
];

/// FND-91: every GET route of the API document is asked with a request that gets as far as the closed database, and
/// answers a reference and nothing else.
#[tokio::test]
async fn every_get_route_answers_a_reference_when_the_database_is_closed() {
    let state = closed_state(true).await;
    let app = router(state.clone()).merge(fhir_router(state));
    let id = Uuid::new_v4().to_string();
    let doc: serde_json::Value =
        serde_json::from_str(include_str!("../../spec/openapi.json")).unwrap();
    let mut wrong = Vec::new();
    let routes = doc["paths"].as_object().unwrap().iter();
    for (route, _) in routes.filter(|(_, methods)| methods.get("get").is_some()) {
        let mut path = route.replace("{seq}", "1").replace("{token}", "TOKEN");
        while let Some((from, to)) = path.find('{').zip(path.find('}')) {
            path.replace_range(from..=to, &id);
        }
        if let Some((_, query)) = QUERIES.iter().find(|(r, _)| r == route) {
            path = format!("{path}?{}", query.replace("ID", &id));
        }
        let expected = NO_DATABASE.iter().find(|(r, _)| r == route);
        let expected = expected.map_or(500, |(_, status)| *status);
        let (status, text) = send(&app, Method::GET, &path, None, false).await;
        if status.as_u16() != expected {
            wrong.push(format!("{route}: {status}, not {expected}: {text:.160}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn mutation_cases_part_1(id: Uuid, other: Uuid) -> Vec<(Method, String, String, bool)> {
    vec![
        (
            Method::POST,
            "/api/admissions".into(),
            format!(r#"{{"person_id":"{id}","bed_id":"{other}"}}"#),
            false,
        ),
        (
            Method::POST,
            format!("/api/admissions/{id}/transfer"),
            format!(r#"{{"new_bed_id":"{other}"}}"#),
            true,
        ),
        (
            Method::POST,
            format!("/api/admissions/{id}/discharge"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/admissions/{id}/cancel-admit"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/admissions/{id}/cancel-discharge"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            "/api/admissions/pre-admit".into(),
            format!(r#"{{"person_id":"{id}","bed_id":"{other}"}}"#),
            false,
        ),
        (
            Method::POST,
            "/api/admissions/cancel-pre-admit".into(),
            format!(r#"{{"person_id":"{id}","bed_id":"{other}"}}"#),
            false,
        ),
        (
            Method::POST,
            "/api/admissions/change-to-inpatient".into(),
            format!(r#"{{"person_id":"{id}","bed_id":"{other}"}}"#),
            false,
        ),
        (
            Method::POST,
            format!("/api/admissions/{id}/change-to-outpatient"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/admissions/{id}/cancel-transfer"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/admissions/{id}/leave-start"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/admissions/{id}/leave-end"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::PUT,
            format!("/api/encounters/{id}/status"),
            r#"{"status":"finished"}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/encounters/{id}/cancel"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/encounters/{id}/first-contact"),
            r#"{"seen_by":"Nurse"}"#.into(),
            false,
        ),
        (
            Method::PUT,
            format!("/api/slots/{id}/capacity"),
            r#"{"capacity":4,"set_by":"Ops"}"#.into(),
            true,
        ),
        (
            Method::PUT,
            format!("/api/slots/{id}/ring-fence"),
            r#"{"ring_fenced":true,"set_by":"Ops"}"#.into(),
            true,
        ),
        (
            Method::POST,
            "/api/session-templates".into(),
            format!(r#"{{"schedule_id":"{id}","name":"Morning","created_by":"Dr A"}}"#),
            false,
        ),
        (
            Method::POST,
            format!("/api/session-templates/{id}/versions/1/approve"),
            r#"{"approved_by":"Dr B"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/slots/{id}/book"),
            format!(r#"{{"person_id":"{other}"}}"#),
            false,
        ),
        (
            Method::POST,
            format!("/api/appointments/{id}/cancel"),
            r#"{"cancelled_by":"patient"}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/appointments/{id}/check-in"),
            r#"{}"#.into(),
            true,
        ),
    ]
}

fn mutation_cases_part_2(id: Uuid, other: Uuid) -> Vec<(Method, String, String, bool)> {
    let _ = other;
    vec![
        (
            Method::POST,
            format!("/api/appointments/{id}/complete"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/appointments/{id}/no-show"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::PUT,
            format!("/api/appointments/{id}/location"),
            r#"{"room":"R1"}"#.into(),
            true,
        ),
        (
            Method::PUT,
            format!("/api/appointments/{id}/barrier"),
            r#"{"barrier_code":"work"}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/appointment-series/{id}/cancel"),
            r#"{"cancelled_by":"clinic"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/work-items/{id}/claim"),
            r#"{"owner":"staff-1"}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/work-items/{id}/release"),
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/work-items/{id}/assign"),
            r#"{"to":"staff-2"}"#.into(),
            true,
        ),
        (
            Method::POST,
            "/api/work-queues/booking/next".into(),
            r#"{}"#.into(),
            false,
        ),
        (
            Method::POST,
            "/api/write-back/replies".into(),
            format!(
                r#"{{"message_id":"m1","action":"confirm","person_id":"{other}","appointment_id":"{id}"}}"#
            ),
            false,
        ),
        (
            Method::POST,
            "/api/write-back/texts".into(),
            r#"{"message_id":"m2","from":"+447700900123","body":"YES"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/inbound-texts/{id}/handled"),
            r#"{"by":"clerk"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/staff-call-tasks/{id}/outcome"),
            r#"{"outcome":"reached"}"#.into(),
            false,
        ),
        (
            Method::POST,
            "/api/print-batches".into(),
            r#"{"created_by":"Clerk"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/print-batches/{id}/sent"),
            r#"{"sent_by":"Clerk"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/contact-problems/{id}/resolve"),
            r#"{"resolved_by":"clerk"}"#.into(),
            false,
        ),
        (
            Method::DELETE,
            format!("/api/letter-templates/{id}/whatsapp-approval"),
            "".into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/letters/{id}/sent"),
            r#"{}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/letters/{id}/failed"),
            r#"{}"#.into(),
            false,
        ),
        (
            Method::DELETE,
            format!("/api/standby/{id}"),
            "".into(),
            true,
        ),
        (
            Method::DELETE,
            format!("/api/waitlist/{id}"),
            "".into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/rtt/{id}/pause"),
            r#"{"reason":"Patient away"}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/rtt/{id}/resume"),
            r#"{}"#.into(),
            true,
        ),
    ]
}

fn mutation_cases_part_3(id: Uuid) -> Vec<(Method, String, String, bool)> {
    vec![
        (
            Method::POST,
            format!("/api/rtt/{id}/stop"),
            r#"{"reason":"Treated"}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/referrals/{id}/close"),
            r#"{"outcome":"closed"}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/support-flags/{id}/resolve"),
            r#"{"outcome":"helped","resolved_by":"Clerk"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/follow-up-tasks/{id}/outcome"),
            r#"{"outcome":"no_answer","closed_by":"Clerk"}"#.into(),
            false,
        ),
        (
            Method::POST,
            "/api/noshow/recalculate".into(),
            r#"{}"#.into(),
            false,
        ),
        (
            Method::POST,
            "/api/tolerances/evaluate".into(),
            r#"{}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/tolerance-alerts/{id}/acknowledge"),
            r#"{"acknowledged_by":"Ops"}"#.into(),
            false,
        ),
        (
            Method::DELETE,
            "/api/tolerances/did_not_attend_rate".into(),
            "".into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/experiments/{id}/stop"),
            r#"{"stopped_by":"Dr A"}"#.into(),
            false,
        ),
        (
            Method::DELETE,
            format!("/api/admin/subscriptions/{id}"),
            "".into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/admin/outbox/dead-letters/{id}/replay"),
            r#"{}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/admin/outbox/dead-letters/{id}/skip"),
            r#"{}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/accounts/{id}/close"),
            r#"{}"#.into(),
            false,
        ),
        (
            Method::DELETE,
            format!("/api/coverages/{id}"),
            "".into(),
            true,
        ),
    ]
}

fn mutation_cases_part_4(id: Uuid) -> Vec<(Method, String, String, bool)> {
    vec![
        (
            Method::POST,
            format!("/api/consents/{id}/revoke"),
            r#"{}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/proxies/{id}/revoke"),
            r#"{"revoked_by":"Clerk"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/reasonable-adjustments/{id}/end"),
            r#"{"ended_by":"Clerk"}"#.into(),
            false,
        ),
        (
            Method::DELETE,
            format!("/api/patients/{id}/channel-optouts/sms"),
            "".into(),
            false,
        ),
        (
            Method::DELETE,
            format!("/api/patients/{id}/transport-eligibility"),
            "".into(),
            false,
        ),
        (
            Method::DELETE,
            format!("/api/patients/{id}/transport-consent"),
            "".into(),
            false,
        ),
        (
            Method::DELETE,
            format!("/api/patients/{id}/whatsapp-optin"),
            "".into(),
            false,
        ),
        (
            Method::DELETE,
            "/api/virtual-ok-services/cardiology".into(),
            "".into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/interpreter-requests/{id}/confirm"),
            r#"{"confirmed_by":"desk"}"#.into(),
            false,
        ),
        (
            Method::DELETE,
            "/api/identity-proofings/sub-1?revoked_by=Clerk".into(),
            "".into(),
            false,
        ),
        (
            Method::DELETE,
            format!("/fhir/Schedule/{id}"),
            "".into(),
            false,
        ),
        (Method::DELETE, format!("/fhir/Slot/{id}"), "".into(), false),
    ]
}

fn mutation_cases_part_5(id: Uuid, other: Uuid) -> Vec<(Method, String, String, bool)> {
    vec![
        (Method::POST, format!("/api/patients/{id}/pifu"), r#"{"service_type":"cardiology","conditions":"Contact clinic if symptoms worsen.","opened_by":"Dr A","expires_at":"IN_30_DAYST00:00:00Z"}"#.into(), false),
        (Method::POST, format!("/api/pifu/{id}/request"), r#"{"channel":"portal"}"#.into(), false),
        (Method::POST, format!("/api/pifu/{id}/review"), r#"{"reviewed_by":"Dr A","decision":"extend","expires_at":"IN_36_DAYST00:00:00Z"}"#.into(), false),
        (Method::POST, format!("/api/pifu/requests/{id}/handle"), r#"{"handled_by":"Clerk","outcome":"booked"}"#.into(), false),
        (Method::PUT, format!("/api/patients/{id}/communication-profile"), r#"{"preferred_channel":"sms"}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/communication-profile/verify-mobile"), r#"{"method":"staff"}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/channel-optouts"), r#"{"channel":"sms","recorded_by":"clerk"}"#.into(), false),
        (Method::POST, "/api/validate/identifier".into(), r#"{"system":"https://fhir.nhs.uk/Id/nhs-number","value":"9434765919"}"#.into(), false),
        (Method::PUT, "/api/noshow/rollout/cardiology".into(), r#"{"stage":"shadow","changed_by":"Dr A","note":"Back to shadow while the model is looked at."}"#.into(), false),
        (Method::POST, "/api/noshow/reviews".into(), r#"{"kind":"fairness","reviewer":"Dr A","outcome":"rejected","notes":"The groups differ by more than the policy allows."}"#.into(), false),
        (Method::POST, format!("/api/session-templates/{id}/versions"), r#"{"weekday":1,"start_time":"09:00:00","slot_minutes":20,"effective_from":"IN_30_DAYS","lines":[{"slot_type":"new","slots":4,"ring_fenced":false}],"proposed_by":"Dr A"}"#.into(), false),
        (Method::POST, format!("/api/session-templates/{id}/generate"), r#"{"from":"IN_30_DAYS","to":"IN_36_DAYS","generated_by":"Dr A"}"#.into(), false),
        (Method::POST, "/api/write-back/batch".into(), format!(r#"[{{"message_id":"m1","action":"confirm","person_id":"{id}","appointment_id":"{other}"}}]"#), false),
        (Method::POST, "/api/validation-campaigns".into(), r#"{"name":"Autumn","started_by":"Dr A","limit":10,"reply_in_days":14,"final_wait_days":14}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/asked"), r#"{"asked_by":"Clerk","channel":"phone"}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/answer"), r#"{"answer":"still_needed","recorded_by":"Clerk"}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/letter-sent"), r#"{"sent_by":"Clerk"}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/decision"), r#"{"decision":"keep","decided_by":"Dr A"}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/reinstate"), r#"{"reinstated_by":"Dr A","reason":"still needed"}"#.into(), false),
        (Method::POST, "/api/standby".into(), format!(r#"{{"person_id":"{id}","service_type":"cardiology"}}"#), false),
        (Method::POST, format!("/api/standby/{id}/book"), format!(r#"{{"slot_id":"{other}"}}"#), true),
        (Method::POST, "/api/referrals".into(), format!(r#"{{"person_id":"{id}","target_service":"cardiology","source":"gp"}}"#), false),
        (Method::POST, format!("/api/referrals/{id}/waitlist"), r#"{"breach_weeks":18}"#.into(), false),
        (Method::POST, format!("/api/referrals/{id}/triage"), r#"{"outcome":"redirected","triaged_by":"Dr A","note":"For the other clinic.","redirect_to_service":"physiotherapy"}"#.into(), true),
        (Method::POST, format!("/api/referrals/{id}/book-first-available"), r#"{}"#.into(), false),
        (Method::POST, "/api/waitlist".into(), format!(r#"{{"person_id":"{id}","target_service":"cardiology","priority":"routine"}}"#), false),
        (Method::POST, format!("/api/waitlist/{id}/book"), format!(r#"{{"slot_id":"{other}"}}"#), true),
        (Method::PUT, format!("/api/waitlist/{id}/clinical-priority"), r#"{"clinical_priority":"P2","set_by":"Dr A","review_by":"IN_30_DAYS"}"#.into(), true),
        (Method::PUT, format!("/api/waitlist/{id}/follow-up-target"), r#"{"target_date":"IN_30_DAYS","set_by":"Dr A"}"#.into(), true),
        (Method::POST, "/api/rtt/start".into(), format!(r#"{{"person_id":"{id}","target_service":"cardiology","breach_weeks":18}}"#), false),
        (Method::POST, "/api/accounts".into(), format!(r#"{{"person_id":"{id}","currency":"GBP"}}"#), false),
        (Method::POST, "/api/charges".into(), format!(r#"{{"account_id":"{id}","code":"C01","description":"Exam","amount_value":"50.00","amount_currency":"GBP"}}"#), false),
        (Method::POST, "/api/invoices".into(), format!(r#"{{"account_id":"{id}","charge_ids":["{other}"]}}"#), false),
        (Method::POST, "/api/payments".into(), format!(r#"{{"invoice_id":"{id}","amount_value":"50.00","amount_currency":"GBP","method":"card"}}"#), false),
        (Method::POST, "/api/coverages".into(), format!(r#"{{"id":"{other}","person_id":"{id}","account_id":null,"status":"active","kind":"insurance","subscriber_id":null,"payor_name":"A payer","payor_identifier":null,"policy_number":"P1","group_number":null,"relationship":"self","start_date":"2026-06-01","end_date":null,"created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-01T00:00:00Z"}}"#), false),
        (Method::POST, format!("/api/patients/{id}/consents"), format!(r#"{{"id":"{other}","person_id":"{id}","consent_type":"marketing","status":"active","granted_date":"2026-06-01","expiry_date":null,"revoked_date":null,"purpose":null,"method":null,"created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-01T00:00:00Z"}}"#), false),
        (Method::POST, format!("/api/referrals/{id}/suspicions"), r#"{"condition":"cancer","suspected_on":"2026-06-01","suspected_by":"Dr A","recorded_by":"Clerk"}"#.into(), false),
        (Method::POST, format!("/api/suspicions/{id}/stop"), r#"{"reason":"downgraded","stopped_on":"2026-06-02","stopped_by":"Dr A"}"#.into(), true),
        (Method::POST, format!("/api/suspicions/{id}/amend"), r#"{"suspected_by":"Dr B","amended_by":"Clerk","reason":"Wrong name taken down."}"#.into(), true),
        (Method::POST, format!("/api/encounters/{id}/triage"), r#"{"triage_system":"mts","category":"urgent","assessed_by":"Nurse"}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/proxies"), format!(r#"{{"proxy_person_id":"{other}","relationship":"carer","basis":"patient_consent","scopes":["confirm"],"recorded_by":"Dr A","expires_at":"IN_30_DAYST00:00:00Z"}}"#), false),
        (Method::POST, format!("/api/patients/{id}/reasonable-adjustments"), r#"{"code":"easy_read","recorded_by":"Clerk"}"#.into(), false),
        (Method::POST, "/api/admin/subscriptions".into(), r#"{"topic":"appointment","endpoint":"https://hook.example/sub","secret":"s"}"#.into(), false),
        (Method::POST, "/api/experiments".into(), r#"{"template_name":"reminder","started_by":"Dr A","variants":{"A":"reminder-a","B":"reminder-b"}}"#.into(), false),
        (Method::PUT, "/api/tolerances/did_not_attend_rate".into(), r#"{"target":0.05,"tolerance":0.02,"escalate_beyond":0.05,"set_by":"Ops"}"#.into(), false),
        (Method::PUT, "/api/follow-up-policies/oncology".into(), r#"{"approved_by":"Dr A"}"#.into(), false),
        (Method::POST, "/api/support-flags".into(), format!(r#"{{"person_id":"{id}","kind":"needs_support_call","created_by":"Clerk"}}"#), false),
        (Method::PUT, "/api/virtual-ok-services/cardiology".into(), r#"{"approved_by":"Dr A"}"#.into(), false),
        (Method::POST, format!("/api/appointments/{id}/video-failed"), r#"{}"#.into(), false),
        (Method::POST, format!("/api/appointments/{id}/conversion/confirm"), r#"{"reviewed_by":"Dr A"}"#.into(), false),
        (Method::PUT, format!("/api/patients/{id}/transport-eligibility"), r#"{"basis":"Cannot use public transport.","eligible_by":"Clerk"}"#.into(), false),
        (Method::PUT, format!("/api/patients/{id}/transport-consent"), r#"{"basis":"Asked in clinic.","recorded_by":"Clerk"}"#.into(), false),
        (Method::PUT, format!("/api/patients/{id}/whatsapp-optin"), r#"{"recorded_by":"Clerk","source":"in_person"}"#.into(), false),
        (Method::PUT, format!("/api/letter-templates/{id}/whatsapp-approval"), r#"{"provider_template_id":"t1","approved_by":"Ops"}"#.into(), false),
        (Method::POST, "/api/write-back/receipts".into(), format!(r#"{{"letter_id":"{id}","receipt_id":"r1","carrier":"print","event":"delivered"}}"#), false),
        (Method::POST, "/api/write-back/ivr/menu".into(), r#"{"token":"TOKEN"}"#.into(), false),
        (Method::POST, "/api/write-back/ivr/press".into(), r#"{"token":"TOKEN","state":"menu","digit":"1"}"#.into(), false),
        (Method::POST, format!("/api/slot-releases/{id}/offer"), r#"{}"#.into(), false),
        (Method::POST, "/api/offer-links/TOKEN/accept".into(), r#"{}"#.into(), false),
        (Method::POST, "/api/reply-links/TOKEN/confirm".into(), r#"{}"#.into(), false),
        (Method::POST, "/api/reply-links/TOKEN/rebook".into(), format!(r#"{{"slot_id":"{other}"}}"#), false),
        (Method::PUT, "/api/identity-proofings/sub-1".into(), format!(r#"{{"person_id":"{id}","method":"in_person","proofed_by":"Clerk"}}"#), false),
        (Method::PUT, "/api/analytics/deprivation-lookup?dataset=test&loaded_by=Ops".into(), "postcode,quintile\nCF10 1AA,1\n".into(), false),
        (Method::PUT, format!("/api/analytics/demographics/{id}"), r#"{"age_band":"25-34","deprivation_quintile":3,"source":"wimd"}"#.into(), false),
        (Method::POST, "/api/analytics/demographics/refresh".into(), r#"{"limit":10}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/communication-needs/review"), r#"{"reviewed_by":"Clerk"}"#.into(), false),
        (Method::POST, "/fhir/r4/Appointment/$find".into(), format!(r#"{{"resourceType":"Parameters","parameter":[{{"name":"patient-reference","valueReference":{{"reference":"Patient/{id}"}}}},{{"name":"start","valueDateTime":"2026-06-01T09:00:00Z"}},{{"name":"end","valueDateTime":"2026-06-02T09:00:00Z"}}]}}"#), false),
        (Method::POST, "/fhir/r4/Appointment/$hold".into(), format!(r#"{{"resourceType":"Parameters","parameter":[{{"name":"appointment-reference","valueReference":{{"reference":"Appointment/{id}"}}}}]}}"#), false),
        (Method::POST, "/fhir/r4/Appointment/$book".into(), format!(r#"{{"resourceType":"Parameters","parameter":[{{"name":"appointment-reference","valueReference":{{"reference":"Appointment/{id}"}}}}]}}"#), false),
        (Method::POST, "/fhir/Schedule".into(), format!(r#"{{"resourceType":"Schedule","actor":[{{"reference":"Practitioner/{id}"}}]}}"#), false),
        (Method::POST, "/fhir/Slot".into(), format!(r#"{{"resourceType":"Slot","schedule":{{"reference":"Schedule/{id}"}},"start":"2026-06-01T09:00:00Z","end":"2026-06-01T09:30:00Z","status":"free"}}"#), false),
        (Method::POST, "/fhir".into(), format!(r#"{{"resourceType":"Bundle","type":"transaction","entry":[{{"resource":{{"resourceType":"Slot","schedule":{{"reference":"Schedule/{id}"}},"start":"2026-06-01T09:00:00Z","end":"2026-06-01T09:30:00Z","status":"free"}},"request":{{"method":"POST","url":"Slot"}}}}]}}"#), false),
    ]
}

fn mutation_cases_part_6(id: Uuid, other: Uuid) -> Vec<(Method, String, String, bool)> {
    vec![
        (Method::PUT, format!("/fhir/Schedule/{id}"), format!(r#"{{"resourceType":"Schedule","actor":[{{"reference":"Practitioner/{other}"}}]}}"#), true),
        (Method::PUT, format!("/fhir/Slot/{id}"), format!(r#"{{"resourceType":"Slot","schedule":{{"reference":"Schedule/{other}"}},"start":"2026-06-01T09:00:00Z","end":"2026-06-01T09:30:00Z","status":"free"}}"#), true),
        (Method::DELETE, format!("/fhir/$export-status/{id}"), "".into(), false),
        (Method::POST, "/api/absences".into(), format!(r#"{{"owner_kind":"practitioner","owner_id":"{id}","starts_at":"IN_30_DAYST00:00:00Z","ends_at":"IN_36_DAYST00:00:00Z"}}"#), false),
        (Method::POST, format!("/api/absences/{id}/withdraw"), "".into(), false),
        (Method::PUT, "/api/admin/messaging/pause".into(), r#"{"reason":"test"}"#.into(), false),
        (Method::DELETE, "/api/admin/messaging/pause".into(), "".into(), false),
        (Method::POST, "/api/appointment-series".into(), format!(r#"{{"person_id":"{id}","service_type":"cardiology","start_datetime":"IN_30_DAYST09:00:00Z","duration_minutes":20,"rule":{{"frequency":"weekly","interval":1,"by_weekday":[],"end":{{"kind":"count","count":3}}}}}}"#), false),
        (Method::POST, format!("/api/appointments/{id}/rebook"), format!(r#"{{"offer_id":"{id}","slot_id":"{other}"}}"#), true),
        (Method::POST, "/api/audit/reads".into(), r#"{"page":"/rtt","returned":3}"#.into(), false),
        (Method::POST, "/api/facilities".into(), format!(r#"{{"id":"{id}","name":"F","code":"F","address":{{"line1":"1 Road","city":"Town","postal_code":"AB1 2CD","country":"XX"}},"active":true,"created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-01T00:00:00Z"}}"#), false),
        (Method::POST, "/api/wards".into(), format!(r#"{{"id":"{id}","facility_id":"{other}","name":"W","code":"W","capacity":4,"active":true,"created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-01T00:00:00Z"}}"#), false),
        (Method::POST, "/api/rooms".into(), format!(r#"{{"id":"{id}","ward_id":"{other}","name":"R","code":"R","active":true,"created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-01T00:00:00Z"}}"#), false),
        (Method::POST, "/api/beds".into(), format!(r#"{{"id":"{id}","room_id":"{other}","name":"B","code":"B","status":"available","closure_pending":false,"created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-01T00:00:00Z"}}"#), false),
        (Method::PUT, format!("/api/beds/{id}/status"), r#"{"status":"cleaning"}"#.into(), true),
        (Method::PUT, format!("/api/coverages/{id}"), format!(r#"{{"id":"{id}","person_id":"{other}","account_id":null,"status":"active","kind":"self_pay","subscriber_id":null,"payor_name":"P","payor_identifier":null,"policy_number":"N1","group_number":null,"relationship":"self","start_date":"2026-06-01","end_date":null,"created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-01T00:00:00Z"}}"#), true),
        (Method::POST, format!("/api/interpreter-requests/to-cancel/{id}/done"), r#"{"done_by":"Clerk"}"#.into(), false),
        (Method::POST, "/api/letter-template-groups".into(), r#"{"name":"g","variants":[{"locale":"en-001","subject":"s","body_tera":"Hi"},{"locale":"cy-001","subject":"s","body_tera":"Hi"}],"channels":["print"],"required_variables":[]}"#.into(), false),
        (Method::POST, "/api/letter-templates".into(), format!(r#"{{"id":"{id}","name":"T","subject":"s","body_tera":"Hello","required_variables":[],"channels":["print"],"active":false,"locale":"en-001","created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-01T00:00:00Z"}}"#), false),
        (Method::PUT, format!("/api/letter-templates/{id}"), format!(r#"{{"id":"{id}","name":"T","subject":"s","body_tera":"Hello","required_variables":[],"channels":["print"],"active":false,"locale":"en-001","created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-01T00:00:00Z"}}"#), true),
        (Method::PUT, "/api/letter-templates/kinds/wording".into(), r#"{"kind":"survey"}"#.into(), false),
        (Method::POST, "/api/letters/generate".into(), format!(r#"{{"person_id":"{id}","template_id":"{other}","channel":"print"}}"#), false),
        (Method::POST, "/api/letters/preview".into(), format!(r#"{{"person_id":"{id}","template_id":"{other}"}}"#), false),
        (Method::POST, format!("/api/letters/{id}/returned"), r#"{"reason":"gone away"}"#.into(), false),
        (Method::POST, format!("/api/pathways/{id}/still-needed-checks"), r#"{"asked_by":"Nurse"}"#.into(), false),
        (Method::POST, format!("/api/still-needed-checks/{id}/answer"), r#"{"answer":"still_needed","recorded_by":"Nurse"}"#.into(), false),
        (Method::PUT, format!("/api/patients/{id}/interpreter-need"), r#"{"kind":"bsl","recorded_by":"Nurse"}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/message-kind-refusals"), r#"{"kind":"survey"}"#.into(), false),
        (Method::DELETE, format!("/api/patients/{id}/message-kind-refusals/survey"), "".into(), false),
        (Method::POST, format!("/api/patients/{id}/record-holds"), r#"{"reason":"a claim"}"#.into(), false),
        (Method::POST, format!("/api/record-holds/{id}/release"), r#"{"reason":"settled"}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/retention-dispositions"), r#"{"record_class":"message","decision":"keep","cutoff":"2026-06-01","reason":"review"}"#.into(), false),
        (Method::POST, format!("/api/proxy/appointments/{id}/cancel"), format!(r#"{{"proxy_person_id":"{other}"}}"#), true),
        (Method::POST, format!("/api/proxy/appointments/{id}/rebook"), format!(r#"{{"proxy_person_id":"{other}","slot_id":"{id}"}}"#), true),
        (Method::POST, format!("/api/work-items/{id}/phone-outcome"), r#"{"outcome":"reached"}"#.into(), false),
        (Method::POST, "/api/work-views".into(), r#"{"name":"Mine"}"#.into(), false),
        (Method::PUT, format!("/api/work-views/{id}/share"), r#"{"role":"clerk"}"#.into(), false),
        (Method::DELETE, format!("/api/work-views/{id}"), "".into(), false),
    ]
}

/// The changing routes of the API document, as method and route.
fn changing_routes() -> Vec<(String, String)> {
    let doc: serde_json::Value =
        serde_json::from_str(include_str!("../../spec/openapi.json")).unwrap();
    let mut out = Vec::new();
    for (route, methods) in doc["paths"].as_object().unwrap() {
        for method in methods.as_object().unwrap().keys() {
            if ["post", "put", "patch", "delete"].contains(&method.as_str()) {
                out.push((method.to_uppercase(), route.clone()));
            }
        }
    }
    out
}

/// Whether a request path is one of this route.
fn fits(route: &str, path: &str) -> bool {
    let path = path.split('?').next().unwrap();
    let (a, b): (Vec<_>, Vec<_>) = (route.split('/').collect(), path.split('/').collect());
    a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| a.starts_with('{') || a == b)
}

/// Where the changing routes this test does not ask begin. The HL7 routes answer an acknowledgement (see the `MSA|AE`
/// tests below), the next two families are in person-service and worker-service, the merge notices are signed, and
/// `check-sms` only counts characters.
const NOT_ASKED: &[&str] = &[
    "/api/hl7/v2/",
    "/api/patients/import",
    "/api/patients/{id}",
    "/api/practitioners",
    "/fhir/Patient",
    "/fhir/Practitioner",
    "/api/upstream/",
    "/api/letter-templates/check-sms",
];

/// Changing routes that answer something else than 500: the first only calculates, the second answers for each reply,
/// and the stand-in for person-service knows nobody to write a letter to.
const OTHER_ANSWERS: &[(&str, u16)] = &[
    ("/api/validate/identifier", 200),
    ("/api/write-back/batch", 200),
    ("/api/letters/generate", 404),
    ("/api/letters/preview", 404),
    // With nobody to tell of it no offer is made, and the database is not asked (FR-298).
    ("/api/slot-releases/{id}/offer", 200),
];

#[tokio::test]
async fn mutation_routes_return_safe_error_responses_when_database_is_closed() {
    let state = closed_state(true).await;
    let app = router(state.clone()).merge(fhir_router(state));
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();

    let mut cases = mutation_cases_part_1(id, other);
    cases.extend(mutation_cases_part_2(id, other));
    cases.extend(mutation_cases_part_3(id));
    cases.extend(mutation_cases_part_4(id));
    cases.extend(mutation_cases_part_5(id, other));
    cases.extend(mutation_cases_part_6(id, other));
    let not_asked: Vec<String> = changing_routes()
        .into_iter()
        .filter(|(method, route)| {
            let asked = cases
                .iter()
                .any(|(m, path, ..)| m.as_str() == method && fits(route, path));
            !asked && route != "/api/patients" && !NOT_ASKED.iter().any(|r| route.starts_with(r))
        })
        .map(|(method, route)| format!("{method} {route}"))
        .collect();
    assert!(
        not_asked.is_empty(),
        "never asked:\n{}",
        not_asked.join("\n")
    );
    let mut wrong = Vec::new();

    for (method, path, body, if_match) in cases {
        let body_opt = if body.is_empty() {
            None
        } else {
            Some(body.as_str())
        };
        let (status, text) = send(&app, method.clone(), &path, body_opt, if_match).await;
        let expected = OTHER_ANSWERS.iter().find(|(r, _)| fits(r, &path));
        if status.as_u16() != expected.map_or(500, |(_, status)| *status) {
            wrong.push(format!("{method} {path}: {status} {text:.160}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test]
async fn upstream_proxy_routes_cover_unwired_and_stub_paths() {
    let unwired = closed_state(false).await;
    let unwired_app = router(unwired);
    let id = Uuid::new_v4();

    // Unwired person/worker services must return 503.
    for path in [
        "/api/patients/search?q=a".to_string(),
        format!("/api/patients/{id}"),
        format!("/api/patients/{id}/masked"),
        format!("/api/patients/{id}/export"),
        format!("/api/patients/{id}/audit"),
        "/api/patients/export.json".to_string(),
        "/api/patients/export.xml".to_string(),
        "/api/patients/export.tsv".to_string(),
        "/api/patients/export.csv".to_string(),
        "/api/practitioners/search?q=a".to_string(),
        format!("/api/practitioners/{id}"),
        format!("/api/practitioners/{id}/masked"),
        format!("/api/practitioners/{id}/export"),
        format!("/api/practitioners/{id}/audit"),
    ] {
        let (status, _) = send(&unwired_app, Method::GET, &path, None, false).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "GET {path}");
    }

    // With the stand-ins the handler runs, and the read cannot be recorded.
    let wired = closed_state(true).await;
    let wired_app = router(wired);
    for path in [
        "/api/patients/export.json",
        "/api/patients/export.xml",
        "/api/patients/export.tsv",
        "/api/patients/export.csv",
    ] {
        let (status, _) = send(&wired_app, Method::GET, path, None, false).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "GET {path}");
    }
    let (status, _) = send(
        &wired_app,
        Method::POST,
        "/api/patients/import",
        Some("[]"),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

struct FailingUpstreams {
    allow_dedupe: bool,
}

#[async_trait::async_trait]
impl patient_administration_system::upstream::PersonClient for FailingUpstreams {
    async fn ping(&self) -> patient_administration_system::Result<()> {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn create(
        &self,
        p: patient_administration_system::upstream::PersonCreate,
        ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::Person>
    {
        if self.allow_dedupe {
            return StubPersonClient::new().create(p, ctx).await;
        }
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn get(
        &self,
        _id: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::Person>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn update(
        &self,
        _id: Uuid,
        _p: patient_administration_system::upstream::PersonCreate,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::Person>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn delete(
        &self,
        _id: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<()> {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn search(
        &self,
        _q: &str,
        _limit: u32,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<Vec<patient_administration_system::upstream::Person>>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn match_persons(
        &self,
        _c: patient_administration_system::upstream::PersonCreate,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<
        Vec<patient_administration_system::upstream::PersonMatch>,
    > {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn check_duplicates(
        &self,
        _c: patient_administration_system::upstream::PersonCreate,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<
        Vec<patient_administration_system::upstream::PersonMatch>,
    > {
        if self.allow_dedupe {
            return Ok(vec![]);
        }
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn merge(
        &self,
        _s: Uuid,
        _t: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::MergeOutcome>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn masked(
        &self,
        _id: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::Person>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn export(
        &self,
        _id: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<serde_json::Value> {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn audit(
        &self,
        _id: Uuid,
        _limit: u32,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<
        Vec<patient_administration_system::upstream::UpstreamAuditEntry>,
    > {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn bulk_export(
        &self,
        _fmt: &str,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<(String, Vec<u8>)> {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn bulk_import(
        &self,
        _ct: &str,
        _body: Vec<u8>,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<serde_json::Value> {
        Err(patient_administration_system::Error::upstream("down"))
    }
}

#[async_trait::async_trait]
impl patient_administration_system::upstream::WorkerClient for FailingUpstreams {
    async fn ping(&self) -> patient_administration_system::Result<()> {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn create(
        &self,
        _w: patient_administration_system::upstream::WorkerCreate,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::Worker>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn get(
        &self,
        _id: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::Worker>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn update(
        &self,
        _id: Uuid,
        _w: patient_administration_system::upstream::WorkerCreate,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::Worker>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn delete(
        &self,
        _id: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<()> {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn search(
        &self,
        _q: &str,
        _limit: u32,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<Vec<patient_administration_system::upstream::Worker>>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn match_workers(
        &self,
        _c: patient_administration_system::upstream::WorkerCreate,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<
        Vec<patient_administration_system::upstream::WorkerMatch>,
    > {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn check_duplicates(
        &self,
        _c: patient_administration_system::upstream::WorkerCreate,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<
        Vec<patient_administration_system::upstream::WorkerMatch>,
    > {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn merge(
        &self,
        _s: Uuid,
        _t: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::MergeOutcome>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn masked(
        &self,
        _id: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<patient_administration_system::upstream::Worker>
    {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn export(
        &self,
        _id: Uuid,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<serde_json::Value> {
        Err(patient_administration_system::Error::upstream("down"))
    }
    async fn audit(
        &self,
        _id: Uuid,
        _limit: u32,
        _ctx: &patient_administration_system::upstream::UserContext,
    ) -> patient_administration_system::Result<
        Vec<patient_administration_system::upstream::UpstreamAuditEntry>,
    > {
        Err(patient_administration_system::Error::upstream("down"))
    }
}

#[tokio::test]
async fn failing_upstream_clients_return_safe_errors_on_proxy_and_hl7_routes() {
    let id = Uuid::new_v4();
    let base = closed_state(false).await;
    let failing = base
        .clone()
        .with_person_client(Arc::new(FailingUpstreams {
            allow_dedupe: false,
        }))
        .with_worker_client(Arc::new(FailingUpstreams {
            allow_dedupe: false,
        }));
    let app = router(failing);

    // Non-object JSON body rejected with 400 on patient and practitioner create/update.
    for (method, path) in [
        (Method::POST, "/api/patients".to_string()),
        (Method::PUT, format!("/api/patients/{id}")),
        (Method::POST, "/api/practitioners".to_string()),
        (Method::PUT, format!("/api/practitioners/{id}")),
    ] {
        let (st, _) = send(&app, method, &path, Some("123"), false).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{path}");
    }

    // Failing upstream returns 502 on every patient/practitioner proxy route.
    for (method, path, body) in [
        (Method::POST, "/api/patients".to_string(), Some("{}")),
        (Method::GET, "/api/patients?q=smith".to_string(), None),
        (Method::GET, format!("/api/patients/{id}/audit"), None),
        (Method::GET, "/api/patients/export.json".to_string(), None),
        (Method::POST, "/api/patients/import".to_string(), Some("[]")),
        (Method::POST, "/api/practitioners".to_string(), Some("{}")),
        (Method::GET, "/api/practitioners?q=jones".to_string(), None),
        (Method::GET, format!("/api/practitioners/{id}/masked"), None),
        (Method::GET, format!("/api/practitioners/{id}/export"), None),
        (Method::GET, format!("/api/practitioners/{id}/audit"), None),
    ] {
        let (st, _) = send(&app, method.clone(), &path, body, false).await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{method} {path}");
    }
    // A deletion asks our own database first whether the patient is in a bed. It is closed here, so person-service is
    // not asked at all (FR-287).
    let path = format!("/api/patients/{id}");
    let (st, _) = send(&app, Method::DELETE, &path, None, false).await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // HL7v2 update/delete/merge with unwired person_client and UUID PID-3 return AE ack.
    let unwired_app = router(base.clone());
    let msh = "MSH|^~\\&|HIS|H|PAS|P|20260601120000||ADT^A08|M1|P|2.5\r";
    let pid_uuid = format!("PID|1||{id}^^^PAS^MR||Doe^Jane\r");
    // Each path takes only its own message type (FR-236).
    let delete_body = format!("{}{pid_uuid}", msh.replace("ADT^A08", "ADT^A23"));
    let mrg_body = format!(
        "{}{pid_uuid}MRG|MRN-OLD\r",
        msh.replace("ADT^A08", "ADT^A40")
    );
    for (path, body) in [
        ("/api/hl7/v2/update", format!("{msh}{pid_uuid}")),
        ("/api/hl7/v2/delete-patient", delete_body.clone()),
        ("/api/hl7/v2/merge", mrg_body.clone()),
    ] {
        let (_, text) = send(&unwired_app, Method::POST, path, Some(&body), false).await;
        assert!(text.contains("MSA|AE|"), "{path} -> {text}");
    }

    // HL7v2 update/delete/merge with failing upstream after person resolution return AE ack.
    let half_app =
        router(base.with_person_client(Arc::new(FailingUpstreams { allow_dedupe: true })));
    for (path, body) in [
        ("/api/hl7/v2/update", format!("{msh}{pid_uuid}")),
        ("/api/hl7/v2/delete-patient", delete_body.clone()),
        ("/api/hl7/v2/merge", mrg_body),
    ] {
        let (_, text) = send(&half_app, Method::POST, path, Some(&body), false).await;
        assert!(text.contains("MSA|AE|"), "{path} -> {text}");
    }

    // HL7v2 merge with StubPersonClient: missing MRG, empty MRG-1, and self-merge.
    let stub_app = router(closed_state(true).await);
    let pid_mrn = "PID|1||MRN-SAME^^^PAS^MR||Doe^Jane\r";
    let msh = msh.replace("ADT^A08", "ADT^A40");
    for body in [
        format!("{msh}{pid_mrn}"),
        format!("{msh}{pid_mrn}MRG|\r"),
        format!("{msh}{pid_mrn}MRG|MRN-SAME\r"),
    ] {
        let (_, text) = send(
            &stub_app,
            Method::POST,
            "/api/hl7/v2/merge",
            Some(&body),
            false,
        )
        .await;
        assert!(text.contains("MSA|AE|"), "merge -> {text}");
    }
}

#[tokio::test]
async fn validation_and_error_branches_for_pifu_noshow_writeback_and_capacity() {
    let state = closed_state(true).await;
    let app = router(state);
    let id = Uuid::new_v4();

    // PIFU review decision validation + closed-DB path.
    for (body, expected) in [
        (
            r#"{"decision":"discharge","expires_at":"IN_30_DAYST00:00:00Z","reviewed_by":"Dr A"}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"decision":"extend","reviewed_by":"Dr A"}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"decision":"bogus","reviewed_by":"Dr A"}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"decision":"extend","expires_at":"IN_30_DAYST00:00:00Z","reviewed_by":"Dr A"}"#,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ] {
        let (st, _) = send(
            &app,
            Method::POST,
            &format!("/api/pifu/{id}/review"),
            Some(body),
            false,
        )
        .await;
        assert_eq!(st, expected, "pifu review {body}");
    }

    // No-show validation & closed-DB error branches.
    let (st, _) = send(
        &app,
        Method::GET,
        "/api/noshow/for-appointments?ids=not-a-uuid",
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send(
        &app,
        Method::GET,
        "/api/noshow/priority-list?cursor=bad-cursor",
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = send(
        &app,
        Method::PUT,
        "/api/noshow/rollout/cardiology",
        Some(r#"{"stage":"live","changed_by":"Dr A","note":"ok"}"#),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send(
        &app,
        Method::POST,
        "/api/noshow/reviews",
        Some(r#"{"kind":"fairness","reviewer":"Dr A","outcome":"approved","notes":"ok"}"#),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Capacity report overflow on default `to = from + 28d` and closed-DB error.
    let (st, _) = send(
        &app,
        Method::GET,
        "/api/capacity/report?service_type=cardiology&from=9999-12-30T00:00:00Z",
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send(
        &app,
        Method::GET,
        "/api/capacity/report?service_type=cardiology",
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // Write-back JSON batch + inbound text on closed pool.
    let (st, _) = send(&app, Method::POST, "/api/write-back/replies", Some(&format!(r#"[{{"message_id":"m1","action":"confirm","appointment_id":"{id}","person_id":"{id}","channel":"sms"}}]"#)), false).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = send(
        &app,
        Method::POST,
        "/api/write-back/texts",
        Some(r#"{"message_id":"t1","from":"+447700900123","body":"YES"}"#),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // Interpreter need + work-queue reminders with x-user-id on closed pool.
    let (st, _) = send(
        &app,
        Method::PUT,
        &format!("/api/patients/{id}/interpreter-need"),
        Some(r#"{"kind":"spoken","language":"cy","recorded_by":"Clerk"}"#),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn work_queue_reminders_and_hl7_siu_error_branches_return_safe_responses() {
    let state = closed_state(true).await;
    let app = router(state);
    let id = Uuid::new_v4();

    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/work-items/reminders")
        .header("x-user-id", "nurse-1")
        .body(Body::empty())
        .expect("req");
    let resp = app.clone().oneshot(req).await.expect("oneshot");
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);

    // HL7v2 SIU^S13 overflow end datetime + SIU^S14 missing SCH.
    let siu_overflow = format!(
        "MSH|^~\\&|HIS|H|PAS|P|20260601120000||SIU^S13|S1|P|2.5\rSCH||{id}|||||||60||^^^99991231235900\rPID|1||{id}^^^PAS^MR||Doe^Jane\r"
    );
    let (_, text) = send(
        &app,
        Method::POST,
        "/api/hl7/v2/schedule-reschedule",
        Some(&siu_overflow),
        false,
    )
    .await;
    assert!(text.contains("MSA|AE|"), "siu overflow -> {text}");
    let siu_no_sch = format!(
        "MSH|^~\\&|HIS|H|PAS|P|20260601120000||SIU^S14|S2|P|2.5\rPID|1||{id}^^^PAS^MR||Doe^Jane\r"
    );
    let (_, text) = send(
        &app,
        Method::POST,
        "/api/hl7/v2/schedule-modify",
        Some(&siu_no_sch),
        false,
    )
    .await;
    assert!(text.contains("MSA|AE|"), "siu no sch -> {text}");
}

#[tokio::test]
async fn triage_audit_analytics_and_fhir_r4_error_branches_return_safe_responses() {
    let state = closed_state(true).await;
    let app = router(state.clone()).merge(fhir_router(state));
    let id = Uuid::new_v4();

    // Triage waits underflow on default `from = to - 24h`.
    let (st, _) = send(
        &app,
        Method::GET,
        "/api/triage/waits?to=-9999-01-01T00:00:00Z",
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Audit BALP export underflow, out-of-range limit, and filtered closed-DB path.
    let (st, _) = send(
        &app,
        Method::GET,
        "/api/audit/balp?to=-9999-01-01T00:00:00Z",
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send(&app, Method::GET, "/api/audit/balp?limit=9999", None, false).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send(
        &app,
        Method::GET,
        &format!("/api/audit/balp?entity_type=bed&entity_id={id}"),
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // Analytics deprivation lookup with query params reaches closed DB.
    let (st, _) = send(
        &app,
        Method::PUT,
        "/api/analytics/deprivation-lookup?dataset=WIMD&loaded_by=Ops",
        Some("CF10 1AA,1\n"),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // FHIR R4 read endpoints return safe OperationOutcome on closed DB.
    for path in [
        format!("/fhir/r4/Appointment/{id}"),
        format!("/fhir/r4/Encounter/{id}"),
        format!("/fhir/r4/ServiceRequest/{id}"),
    ] {
        let (st, text) = send(&app, Method::GET, &path, None, false).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "GET {path}");
        assert!(text.contains("OperationOutcome"), "GET {path} -> {text}");
    }

    // Invalid env settings on triage, PIFU uptake, and no-show model card return safe errors.
    for (var, path) in [
        ("PAS_TRIAGE_TARGETS", "/api/triage/waits"),
        ("PAS_TRIAGE_TARGETS", "/api/triage/queue"),
        ("PAS_ANALYTICS_MIN_K", "/api/reports/pifu"),
        ("PAS_NOSHOW_MEDIUM", "/api/noshow/model-card"),
    ] {
        let prev = std::env::var(var).ok();
        // SAFETY: serialized within this test and restored immediately.
        unsafe { std::env::set_var(var, "not-a-valid-value") };
        let (st, _) = send(&app, Method::GET, path, None, false).await;
        // SAFETY: restore.
        unsafe {
            match prev {
                Some(v) => std::env::set_var(var, v),
                None => std::env::remove_var(var),
            }
        }
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "GET {path}");
    }

    // Waitlist, suspicions, and HL7v2 register (no PV1 + Emergency PV1) error/branch paths.
    let (st, _) = send(
        &app,
        Method::POST,
        "/api/waitlist",
        Some(&format!(
            r#"{{"person_id":"{id}","target_service":"cardiology","priority":"routine"}}"#
        )),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send(
        &app,
        Method::GET,
        "/api/waitlist?service=cardiology",
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send(
        &app,
        Method::POST,
        &format!("/api/referrals/{id}/suspicions"),
        Some(r#"{"condition":"cancer","suspected_on":"2026-06-01","suspected_by":"Dr A"}"#),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = send(
        &app,
        Method::POST,
        &format!("/api/suspicions/{id}/amend"),
        Some(r#"{"amended_by":"Dr A","reason":"typo"}"#),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    let msh_a04 = "MSH|^~\\&|HIS|H|PAS|P|20260601120000||ADT^A04|R1|P|2.5\r";
    let pid_uuid = format!("PID|1||{id}^^^PAS^MR||Doe^Jane\r");
    for body in [
        format!("{msh_a04}{pid_uuid}"),
        format!("{msh_a04}{pid_uuid}PV1|1|E\r"),
    ] {
        let (_, text) = send(
            &app,
            Method::POST,
            "/api/hl7/v2/register",
            Some(&body),
            false,
        )
        .await;
        assert!(text.contains("MSA|AE|"), "register -> {text}");
    }
}

/// FND-32: the FHIR routes and the HL7 merge gave out the text of a database error.
#[tokio::test]
async fn a_fhir_database_error_is_a_reference_and_not_its_text() {
    let state = closed_state(true).await;
    let app = fhir_router(state.clone()).merge(router(state));
    let id = Uuid::new_v4();
    let slot = serde_json::json!({
        "resourceType": "Slot", "id": id, "status": "busy",
        "schedule": { "reference": format!("Schedule/{id}") },
        "start": "2027-01-05T09:00:00Z", "end": "2027-01-05T09:30:00Z",
    });
    let bundle = serde_json::json!({
        "resourceType": "Bundle", "type": "batch",
        "entry": [{ "resource": slot, "request": { "method": "POST", "url": "Slot" } }],
    });
    let mut cases = vec![
        (
            "POST".to_string(),
            "/fhir/Slot".to_string(),
            slot.to_string(),
        ),
        ("POST".into(), "/fhir".into(), bundle.to_string()),
    ];
    for path in [
        "/fhir/Encounter?_lastUpdated=ge2026-11-01T00:00:00Z".into(),
        format!("/fhir/Encounter/{id}"),
        "/fhir/Appointment?_lastUpdated=ge2026-11-01T00:00:00Z".into(),
        format!("/fhir/Appointment/{id}"),
        format!("/fhir/Schedule/{id}"),
        format!("/fhir/Slot/{id}"),
        format!("/fhir/Location/{id}"),
        format!("/fhir/Flag?patient=Patient/{id}"),
        "/fhir/Coverage?_lastUpdated=ge2026-11-01T00:00:00Z".into(),
        format!("/fhir/Coverage/{id}"),
        format!("/fhir/r4/Appointment/{id}"),
        format!("/fhir/r4/Encounter/{id}"),
        format!("/fhir/r4/ServiceRequest/{id}"),
    ] {
        cases.push(("GET".into(), path, String::new()));
    }
    let mut wrong = Vec::new();
    for (method, path, body) in cases {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method.as_str())
                    .uri(&path)
                    .header("content-type", "application/fhir+json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        // The R4 reads have a fixed text of their own.
        let fixed = text.contains("Database error (reference ")
            || path.starts_with("/fhir/r4/") && text.contains("the resource could not be read");
        if !fixed || text.contains("pool") {
            wrong.push(format!("{method} {path}: {text}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// FND-91: what Axum refuses before a FHIR handler runs is an OperationOutcome that quotes nothing of the request.
#[tokio::test]
async fn a_fhir_request_refused_before_its_handler_is_an_operation_outcome() {
    let state = closed_state(true).await;
    let app = fhir_router(state);
    let put = Some("{\"resourceType\": \"Slot\", secret");
    for (method, path, body, expected, code) in [
        (Method::GET, "/fhir/Slot/secret", None, 400, "invalid"),
        (
            Method::GET,
            "/fhir/r4/Encounter/secret",
            None,
            400,
            "invalid",
        ),
        (Method::POST, "/fhir/Slot", put, 400, "invalid"),
        (Method::PATCH, "/fhir/Slot", None, 405, "not-supported"),
    ] {
        let (status, text) = send(&app, method, path, body, false).await;
        assert_eq!(status.as_u16(), expected, "{path}: {text}");
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["issue"][0]["code"], code, "{path}: {text}");
        assert!(!text.contains("secret"), "{path}: {text}");
    }
    // The headers of the refusal are kept.
    let req = Request::patch("/fhir/Slot").body(Body::empty()).unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.headers()["allow"], "POST");
}
