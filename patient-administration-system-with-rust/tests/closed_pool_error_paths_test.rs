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
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    if if_match {
        builder = builder.header("if-match", "\"2026-06-01T12:00:00Z\"");
    }
    let body = body
        .unwrap_or("")
        .replace("IN_30_DAYS", &day_from_now(30))
        .replace("IN_36_DAYS", &day_from_now(36));
    let req = builder.body(Body::from(body)).expect("build request");
    let resp = app.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert!(
        !text.contains("secret_pw") && !text.contains("SELECT "),
        "{uri} leaked internal detail: {text}"
    );
    (status, text)
}

#[tokio::test]
async fn all_get_routes_return_safe_error_responses_when_database_is_closed() {
    let state = closed_state(true).await;
    let app = router(state.clone()).merge(fhir_router(state));
    let id = Uuid::new_v4();
    let id_s = id.to_string();

    let paths: Vec<String> = vec![
        "/api/health".into(),
        format!("/api/admissions/{id_s}"),
        format!("/api/encounters/{id_s}"),
        format!("/api/encounters/{id_s}/triage"),
        "/api/triage/waits".into(),
        "/api/triage/queue".into(),
        format!("/api/slots/{id_s}/attendees"),
        "/api/session-templates".into(),
        "/api/capacity/report?from=2026-06-01&to=2026-06-07".into(),
        "/api/pifu/requests".into(),
        "/api/pifu/due-reviews".into(),
        "/api/interpreter-requests/unconfirmed".into(),
        format!("/api/slots/{id_s}"),
        "/api/appointments".into(),
        format!("/api/appointments/{id_s}"),
        format!("/api/appointments/{id_s}/rebook-options"),
        format!("/api/appointments/{id_s}/history"),
        format!("/api/appointments/{id_s}/lead-time"),
        format!("/api/appointments/{id_s}/transport"),
        format!("/api/appointments/{id_s}/noshow"),
        "/api/virtual-ok-services".into(),
        "/api/conversions/pending".into(),
        "/api/facility/in-facility".into(),
        format!("/api/appointment-series/{id_s}"),
        "/api/communication-needs/due-review".into(),
        "/api/communication-profiles/stale".into(),
        "/api/reply-links/tok-123".into(),
        "/api/staff-call-tasks/open".into(),
        "/api/work-items".into(),
        "/api/work-items/reminders".into(),
        format!("/api/work-items/{id_s}"),
        "/api/inbound-texts/open".into(),
        "/api/offer-links/tok-123".into(),
        "/api/print-queue".into(),
        format!("/api/letters/{id_s}/receipts"),
        "/api/contact-problems".into(),
        "/api/letter-templates".into(),
        format!("/api/letter-templates/{id_s}"),
        format!("/api/letters/{id_s}"),
        format!("/api/referrals/{id_s}/suspicions"),
        "/api/suspicions".into(),
        "/api/suspicion-profile".into(),
        "/api/suspicions/report".into(),
        format!("/api/suspicions/{id_s}"),
        "/api/clinical-priority-reviews/overdue".into(),
        "/api/validation-campaigns".into(),
        format!("/api/validation-campaigns/{id_s}"),
        format!("/api/validation-campaigns/{id_s}/items"),
        "/api/reports/validation-removals".into(),
        "/api/standby".into(),
        format!("/api/standby/{id_s}"),
        "/api/slot-releases".into(),
        format!("/api/slot-releases/{id_s}/candidates"),
        "/api/pathways/due-check".into(),
        format!("/api/slot-releases/{id_s}/offers"),
        "/api/referrals".into(),
        format!("/api/referrals/{id_s}"),
        "/api/waitlist".into(),
        format!("/api/waitlist/{id_s}"),
        format!("/api/rtt/{id_s}/weeks-waiting"),
        format!("/api/rtt/{id_s}/breaching"),
        "/api/identity-proofings/sub-1".to_string(),
        "/api/identity-proofings/sub-1/check?level=P9".to_string(),
        "/api/experiments".into(),
        format!("/api/experiments/{id_s}/readout"),
        "/api/noshow/status".into(),
        "/api/noshow/rollout".into(),
        "/api/noshow/evaluation".into(),
        "/api/noshow/model-card".into(),
        "/api/noshow/fairness-audit".into(),
        format!("/api/noshow/for-appointments?ids={id_s}"),
        "/api/noshow/priority-list".into(),
        "/api/support-flags/open".into(),
        "/api/follow-up-policies".into(),
        "/api/follow-up-tasks/open".into(),
        "/api/analytics/appointment-outcomes".into(),
        "/api/analytics/refill-rates".into(),
        "/api/reports/clinic-activity?from=2026-06-01&to=2026-06-07".into(),
        "/api/reports/follow-up-delay".into(),
        "/api/reports/pifu".into(),
        "/api/tolerances".into(),
        "/api/tolerances/status".into(),
        "/api/tolerance-alerts".into(),
        "/api/audit/recent".into(),
        format!("/api/audit/entity?entity_type=appointment&entity_id={id_s}"),
        "/api/audit/balp".into(),
        "/api/admin/metrics".into(),
        "/api/admin/subscriptions".into(),
        "/api/admin/outbox/unpublished".into(),
        "/api/admin/outbox/dead-letters".into(),
        format!("/api/wards/{id_s}/overview"),
        format!("/api/wards/{id_s}/occupancy"),
        format!("/api/wards/{id_s}/beds"),
        format!("/api/beds/{id_s}"),
        format!("/api/beds/{id_s}/occupancy-events"),
        format!("/api/coverages/{id_s}"),
        format!("/api/accounts/{id_s}/coverages"),
        "/api/facilities".into(),
        format!("/api/facilities/{id_s}"),
        format!("/api/facilities/{id_s}/wards"),
        format!("/api/wards/{id_s}"),
        format!("/api/wards/{id_s}/rooms"),
        format!("/api/rooms/{id_s}"),
        format!("/api/patients/{id_s}/proxies"),
        format!("/api/proxy/patients/{id_s}/appointments"),
        format!("/api/patients/{id_s}/reasonable-adjustments"),
        format!("/api/reasonable-adjustments/for-appointments?ids={id_s}"),
        "/api/reasonable-adjustments/codes".into(),
        format!("/api/patients/{id_s}/communication-profile"),
        format!("/api/patients/{id_s}/channel-optouts"),
        format!("/api/patients/{id_s}/appointments"),
        format!("/api/patients/{id_s}/contact-log"),
        format!("/api/patients/{id_s}/enquiry"),
        format!("/api/patients/{id_s}/waits"),
        format!("/api/patients/{id_s}/appointment-series"),
        format!("/api/patients/{id_s}/encounters"),
        format!("/api/patients/{id_s}/coverages"),
        format!("/api/patients/{id_s}/consents"),
        format!("/api/patients/{id_s}/audit/local"),
        format!("/api/patients/{id_s}/letters"),
        "/api/identifier-schemes".into(),
        format!("/fhir/Flag?patient=Patient/{id_s}"),
        format!("/fhir/Observation?encounter=Encounter/{id_s}"),
        "/fhir/SubscriptionTopic".into(),
        "/fhir/Subscription".into(),
    ];

    for path in paths {
        let (status, text) = send(&app, Method::GET, &path, None, false).await;
        assert!(
            !(status == StatusCode::NOT_FOUND && text.is_empty()),
            "route must exist: GET {path}"
        );
    }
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
            format!(r#"{{"bed_id":"{other}"}}"#),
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
            r#"{"by":"Nurse"}"#.into(),
            false,
        ),
        (
            Method::PUT,
            format!("/api/slots/{id}/capacity"),
            r#"{"capacity":4}"#.into(),
            false,
        ),
        (
            Method::PUT,
            format!("/api/slots/{id}/ring-fence"),
            r#"{"ring_fenced":true}"#.into(),
            false,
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
            false,
        ),
        (
            Method::PUT,
            format!("/api/appointments/{id}/barrier"),
            r#"{"barrier":"transport"}"#.into(),
            false,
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
            r#"{"owner":"staff-2"}"#.into(),
            true,
        ),
        (
            Method::POST,
            "/api/work-queues/calls/next".into(),
            r#"{"owner":"staff-1"}"#.into(),
            false,
        ),
        (
            Method::POST,
            "/api/write-back/replies".into(),
            format!(r#"{{"appointment_id":"{id}","reply":"confirm"}}"#),
            false,
        ),
        (
            Method::POST,
            "/api/write-back/texts".into(),
            r#"{"from":"+447700900123","body":"YES"}"#.into(),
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
            r#"{}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/print-batches/{id}/sent"),
            r#"{}"#.into(),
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
            false,
        ),
        (
            Method::DELETE,
            format!("/api/waitlist/{id}"),
            "".into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/rtt/{id}/pause"),
            r#"{}"#.into(),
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
            r#"{}"#.into(),
            true,
        ),
        (
            Method::POST,
            format!("/api/referrals/{id}/close"),
            r#"{"outcome":"closed"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/support-flags/{id}/resolve"),
            r#"{"resolved_by":"clerk"}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/follow-up-tasks/{id}/outcome"),
            r#"{"outcome":"reached"}"#.into(),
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
            r#"{"by":"ops"}"#.into(),
            false,
        ),
        (
            Method::DELETE,
            "/api/tolerances/dna_rate".into(),
            "".into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/experiments/{id}/stop"),
            r#"{}"#.into(),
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
            false,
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
            r#"{}"#.into(),
            false,
        ),
        (
            Method::POST,
            format!("/api/reasonable-adjustments/{id}/end"),
            r#"{}"#.into(),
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
            "/api/identity-proofings/sub-1".into(),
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

    for (method, path, body, if_match) in cases {
        let body_opt = if body.is_empty() {
            None
        } else {
            Some(body.as_str())
        };
        let (status, _) = send(&app, method.clone(), &path, body_opt, if_match).await;
        assert!(
            status.is_client_error() || status.is_server_error(),
            "{method} {path} returned unexpected {status}"
        );
    }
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

    // Wired stubs reach the handler (read-audit against closed DB returns 500 or 200).
    let wired = closed_state(true).await;
    let wired_app = router(wired);
    for path in [
        "/api/patients/export.json",
        "/api/patients/export.xml",
        "/api/patients/export.tsv",
        "/api/patients/export.csv",
    ] {
        let (status, _) = send(&wired_app, Method::GET, path, None, false).await;
        assert!(
            status == StatusCode::OK || status == StatusCode::INTERNAL_SERVER_ERROR,
            "GET {path} returned {status}"
        );
    }
    let (status, _) = send(
        &wired_app,
        Method::POST,
        "/api/patients/import",
        Some("[]"),
        false,
    )
    .await;
    assert!(status == StatusCode::OK || status == StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn remaining_post_put_and_fhir_routes_return_safe_errors_when_database_is_closed() {
    let state = closed_state(true).await;
    let app = router(state.clone()).merge(fhir_router(state));
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();

    let cases: Vec<(Method, String, String, bool)> = vec![
        (Method::POST, format!("/api/patients/{id}/pifu"), r#"{"service_type":"cardiology","conditions":"Contact clinic if symptoms worsen.","opened_by":"Dr A","expires_at":"IN_30_DAYST00:00:00Z"}"#.into(), false),
        (Method::POST, format!("/api/pifu/{id}/request"), r#"{"channel":"portal"}"#.into(), false),
        (Method::POST, format!("/api/pifu/{id}/review"), r#"{"reviewed_by":"Dr A","outcome":"extend","new_expires_at":"2027-06-01T00:00:00Z"}"#.into(), false),
        (Method::POST, format!("/api/pifu/requests/{id}/handle"), r#"{"handled_by":"Clerk","outcome":"booked"}"#.into(), false),
        (Method::PUT, format!("/api/patients/{id}/communication-profile"), r#"{"preferred_channel":"sms"}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/communication-profile/verify-mobile"), r#"{"method":"staff"}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/channel-optouts"), r#"{"channel":"sms","recorded_by":"clerk"}"#.into(), false),
        (Method::POST, "/api/validate/identifier".into(), r#"{"system":"https://fhir.nhs.uk/Id/nhs-number","value":"9434765919"}"#.into(), false),
        (Method::PUT, "/api/noshow/rollout/cardiology".into(), r#"{"stage":"live","changed_by":"Dr A"}"#.into(), false),
        (Method::POST, "/api/noshow/reviews".into(), r#"{"kind":"fairness","reviewer":"Dr A","decision":"approved","notes":"ok"}"#.into(), false),
        (Method::POST, format!("/api/session-templates/{id}/versions"), r#"{"weekday":1,"start_time":"09:00:00","slot_minutes":20,"effective_from":"IN_30_DAYS","lines":[{"slot_type":"new","slots":4,"ring_fenced":false}],"proposed_by":"Dr A"}"#.into(), false),
        (Method::POST, format!("/api/session-templates/{id}/generate"), r#"{"from":"IN_30_DAYS","to":"IN_36_DAYS","generated_by":"Dr A"}"#.into(), false),
        (Method::POST, "/api/write-back/batch".into(), r#"{"replies":[]}"#.into(), false),
        (Method::POST, "/api/validation-campaigns".into(), r#"{"name":"Autumn","started_by":"Dr A","limit":10,"reply_in_days":14,"final_wait_days":14}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/asked"), r#"{"asked_by":"Clerk","channel":"phone"}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/answer"), r#"{"answer":"still_needed","recorded_by":"Clerk"}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/letter-sent"), r#"{"sent_by":"Clerk"}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/decision"), r#"{"decision":"keep","decided_by":"Dr A"}"#.into(), false),
        (Method::POST, format!("/api/validation-campaigns/{id}/items/{other}/reinstate"), r#"{"reinstated_by":"Dr A","reason":"still needed"}"#.into(), false),
        (Method::POST, "/api/standby".into(), format!(r#"{{"person_id":"{id}","service_type":"cardiology"}}"#), false),
        (Method::POST, format!("/api/standby/{id}/book"), format!(r#"{{"slot_id":"{other}"}}"#), false),
        (Method::POST, "/api/referrals".into(), format!(r#"{{"person_id":"{id}","target_service":"cardiology","source":"gp"}}"#), false),
        (Method::POST, format!("/api/referrals/{id}/waitlist"), r#"{"breach_weeks":18}"#.into(), false),
        (Method::POST, format!("/api/referrals/{id}/triage"), r#"{"outcome":"accept","triaged_by":"Dr A"}"#.into(), false),
        (Method::POST, format!("/api/referrals/{id}/book-first-available"), r#"{}"#.into(), false),
        (Method::POST, "/api/waitlist".into(), format!(r#"{{"person_id":"{id}","target_service":"cardiology"}}"#), false),
        (Method::POST, format!("/api/waitlist/{id}/book"), format!(r#"{{"slot_id":"{other}"}}"#), false),
        (Method::PUT, format!("/api/waitlist/{id}/clinical-priority"), r#"{"priority":"P2","set_by":"Dr A","review_by":"IN_30_DAYS"}"#.into(), false),
        (Method::PUT, format!("/api/waitlist/{id}/follow-up-target"), r#"{"target_date":"IN_30_DAYS","set_by":"Dr A"}"#.into(), false),
        (Method::POST, "/api/rtt/start".into(), format!(r#"{{"person_id":"{id}","target_service":"cardiology","breach_weeks":18}}"#), false),
        (Method::POST, "/api/accounts".into(), format!(r#"{{"person_id":"{id}","currency":"GBP"}}"#), false),
        (Method::POST, "/api/charges".into(), format!(r#"{{"account_id":"{id}","code":"C01","description":"Exam","amount":"50.00","currency":"GBP"}}"#), false),
        (Method::POST, "/api/invoices".into(), format!(r#"{{"account_id":"{id}"}}"#), false),
        (Method::POST, "/api/payments".into(), format!(r#"{{"invoice_id":"{id}","amount":"50.00","currency":"GBP","method":"card"}}"#), false),
        (Method::POST, "/api/coverages".into(), format!(r#"{{"person_id":"{id}","payor_name":"NHS","policy_number":"P1"}}"#), false),
        (Method::POST, format!("/api/patients/{id}/consents"), r#"{"consent_type":"marketing","granted":true}"#.into(), false),
        (Method::POST, format!("/api/referrals/{id}/suspicions"), r#"{"condition":"lung","suspected_on":"2026-06-01","suspected_by":"Dr A"}"#.into(), false),
        (Method::POST, format!("/api/suspicions/{id}/stop"), r#"{"reason":"ruled_out","stopped_on":"2026-06-02","stopped_by":"Dr A"}"#.into(), true),
        (Method::POST, format!("/api/suspicions/{id}/amend"), r#"{"suspected_by":"Dr B"}"#.into(), true),
        (Method::POST, format!("/api/encounters/{id}/triage"), r#"{"category":"03","assessed_by":"Nurse"}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/proxies"), format!(r#"{{"proxy_person_id":"{other}","relationship":"carer","granted_by":"Dr A","scope":["read"]}}"#), false),
        (Method::POST, format!("/api/patients/{id}/reasonable-adjustments"), r#"{"code":"interpreter","recorded_by":"Clerk"}"#.into(), false),
        (Method::POST, "/api/admin/subscriptions".into(), r#"{"topic":"appointments","endpoint":"https://hook.example/sub","secret":"s"}"#.into(), false),
        (Method::POST, "/api/experiments".into(), r#"{"name":"exp1","started_by":"Dr A","arms":["control","treatment"]}"#.into(), false),
        (Method::PUT, "/api/tolerances/dna_rate".into(), r#"{"green":0.05,"amber":0.10,"set_by":"Ops"}"#.into(), false),
        (Method::PUT, "/api/follow-up-policies/oncology".into(), r#"{"approved_by":"Dr A"}"#.into(), false),
        (Method::POST, "/api/support-flags".into(), format!(r#"{{"person_id":"{id}","kind":"transport","recorded_by":"Clerk"}}"#), false),
        (Method::PUT, "/api/virtual-ok-services/cardiology".into(), r#"{"approved_by":"Dr A"}"#.into(), false),
        (Method::POST, format!("/api/appointments/{id}/video-failed"), r#"{}"#.into(), false),
        (Method::POST, format!("/api/appointments/{id}/conversion/confirm"), r#"{"reviewed_by":"Dr A"}"#.into(), false),
        (Method::PUT, format!("/api/patients/{id}/transport-eligibility"), r#"{"recorded_by":"Clerk"}"#.into(), false),
        (Method::PUT, format!("/api/patients/{id}/transport-consent"), r#"{"recorded_by":"Clerk"}"#.into(), false),
        (Method::PUT, format!("/api/patients/{id}/whatsapp-optin"), r#"{"recorded_by":"Clerk"}"#.into(), false),
        (Method::PUT, format!("/api/letter-templates/{id}/whatsapp-approval"), r#"{"provider_template_name":"t1","approved_by":"Ops"}"#.into(), false),
        (Method::POST, "/api/write-back/receipts".into(), format!(r#"{{"letter_id":"{id}","status":"delivered"}}"#), false),
        (Method::POST, "/api/write-back/ivr/menu".into(), r#"{"from":"+447700900123"}"#.into(), false),
        (Method::POST, "/api/write-back/ivr/press".into(), r#"{"from":"+447700900123","digit":"1"}"#.into(), false),
        (Method::POST, format!("/api/slot-releases/{id}/offer"), r#"{}"#.into(), false),
        (Method::POST, "/api/offer-links/tok-123/accept".into(), r#"{}"#.into(), false),
        (Method::POST, "/api/reply-links/tok-123/confirm".into(), r#"{}"#.into(), false),
        (Method::POST, "/api/reply-links/tok-123/rebook".into(), format!(r#"{{"slot_id":"{other}"}}"#), false),
        (Method::PUT, "/api/identity-proofings/sub-1".into(), r#"{"level":"P9","verified_by":"NHS Login"}"#.into(), false),
        (Method::PUT, "/api/analytics/deprivation-lookup".into(), r#"{"dataset":"WIMD","loaded_by":"Ops","csv":"CF10 1AA,1"}"#.into(), false),
        (Method::PUT, format!("/api/analytics/demographics/{id}"), r#"{"age_band":"25-34","deprivation_quintile":3,"source":"wimd"}"#.into(), false),
        (Method::POST, "/api/analytics/demographics/refresh".into(), r#"{"limit":10}"#.into(), false),
        (Method::POST, format!("/api/patients/{id}/communication-needs/review"), r#"{"reviewed_by":"Clerk"}"#.into(), false),
        (Method::POST, "/fhir/r4/Appointment/$find".into(), r#"{"resourceType":"Parameters","parameter":[{"name":"start","valueDateTime":"2026-06-01T09:00:00Z"},{"name":"end","valueDateTime":"2026-06-02T09:00:00Z"}]}"#.into(), false),
        (Method::POST, "/fhir/r4/Appointment/$hold".into(), format!(r#"{{"resourceType":"Parameters","parameter":[{{"name":"appointment-reference","valueReference":{{"reference":"Appointment/{id}"}}}}]}}"#), false),
        (Method::POST, "/fhir/r4/Appointment/$book".into(), format!(r#"{{"resourceType":"Parameters","parameter":[{{"name":"appointment-reference","valueReference":{{"reference":"Appointment/{id}"}}}}]}}"#), false),
        (Method::POST, "/fhir/Schedule".into(), format!(r#"{{"resourceType":"Schedule","actor":[{{"reference":"Practitioner/{id}"}}]}}"#), false),
        (Method::POST, "/fhir/Slot".into(), format!(r#"{{"resourceType":"Slot","schedule":{{"reference":"Schedule/{id}"}},"start":"2026-06-01T09:00:00Z","end":"2026-06-01T09:30:00Z","status":"free"}}"#), false),
        (Method::POST, "/fhir".into(), r#"{"resourceType":"Bundle","type":"transaction","entry":[]}"#.into(), false),
    ];

    for (method, path, body, if_match) in cases {
        let (status, text) = send(&app, method.clone(), &path, Some(&body), if_match).await;
        assert!(
            !(status == StatusCode::NOT_FOUND && text.is_empty()),
            "{method} {path} returned unmatched 404"
        );
    }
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
        (Method::DELETE, format!("/api/patients/{id}"), None),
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
    assert!(st.is_client_error() || st.is_server_error());
    let (st, _) = send(
        &app,
        Method::POST,
        "/api/noshow/reviews",
        Some(r#"{"kind":"fairness","reviewer":"Dr A","outcome":"approved","notes":"ok"}"#),
        false,
    )
    .await;
    assert!(st.is_client_error() || st.is_server_error());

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
    assert!(st.is_client_error() || st.is_server_error());
    let (st, _) = send(
        &app,
        Method::POST,
        "/api/write-back/texts",
        Some(r#"{"message_id":"t1","from":"+447700900123","body":"YES"}"#),
        false,
    )
    .await;
    assert!(st.is_client_error() || st.is_server_error());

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
        assert!(
            st.is_client_error() || st.is_server_error(),
            "GET {path} -> {st}"
        );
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
    assert!(st.is_client_error() || st.is_server_error());
    let (st, _) = send(
        &app,
        Method::POST,
        &format!("/api/suspicions/{id}/amend"),
        Some(r#"{"amended_by":"Dr A","reason":"typo"}"#),
        true,
    )
    .await;
    assert!(st.is_client_error() || st.is_server_error());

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
