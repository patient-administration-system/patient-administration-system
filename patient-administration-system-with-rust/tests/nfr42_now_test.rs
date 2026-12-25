//! NFR-42: every time entry offers "Now", saved as UTC. One test needs PostgreSQL (`cargo test -- --ignored`).

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::Timestamp;
use patient_administration_system::api::rest::{AppState, handlers_adt};
use patient_administration_system::api::rest::{handlers_pifu, handlers_proxy};
use patient_administration_system::api::rest::{handlers_receipts, handlers_referrals};
use patient_administration_system::api::rest::{handlers_series, handlers_triage, router};
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::entry_time::{received, with_received};
use patient_administration_system::models::appointment_series::RecurrenceEnd;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use tower::ServiceExt;
use uuid::Uuid;

/// Every instant a documented request body takes, as `schema.field`. Each is read with "now" below.
const ENTERED: &[&str] = &[
    "AdmitBody.admitted_at",
    "CreateSeriesBody.start_datetime",
    "DischargeBody.discharged_at",
    "FirstContactBody.seen_at",
    "GrantBody.expires_at",
    "InboundText.received_at",
    "NewAbsence.ends_at",
    "NewAbsence.starts_at",
    "OpenBody.expires_at",
    "ReceiptBody.occurred_at",
    "RecurrenceEnd.until",
    "ReplyRequest.received_at",
    "TransferBody.transferred_at",
    "handlers_pifu.ReviewBody.expires_at",
    "handlers_referrals.CreateBody.received_at",
    "handlers_triage.TriageBody.assessed_at",
];

/// Fields of whole records that a body may carry which are bookkeeping, not something a caller enters.
const BOOKKEEPING: &[&str] = &["created_at", "updated_at"];

/// The date-time fields under `schema`, followed through references.
fn instants(
    doc: &Value,
    name: &str,
    schema: &Value,
    seen: &mut BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    if let Some(r) = schema["$ref"].as_str() {
        let n = r.rsplit('/').next().unwrap();
        if seen.insert(n.to_string()) {
            instants(doc, n, &doc["components"]["schemas"][n], seen, out);
        }
        return;
    }
    if let Some(props) = schema["properties"].as_object() {
        for (field, p) in props {
            if p["format"] == "date-time" && !BOOKKEEPING.contains(&field.as_str()) {
                out.insert(format!("{name}.{field}"));
            }
            instants(doc, name, p, seen, out);
        }
    }
    if schema["items"].is_object() {
        instants(doc, name, &schema["items"], seen, out);
    }
    for key in ["oneOf", "anyOf", "allOf"] {
        for v in schema[key].as_array().into_iter().flatten() {
            instants(doc, name, v, seen, out);
        }
    }
}

/// A new time input fails here until it takes "now" and is listed.
#[test]
fn every_documented_time_input_is_listed_here() {
    let doc: Value = serde_json::from_str(include_str!("../../spec/openapi.json")).unwrap();
    let mut found = BTreeSet::new();
    for operations in doc["paths"].as_object().unwrap().values() {
        for (method, op) in operations.as_object().unwrap() {
            if !["post", "put", "patch"].contains(&method.as_str()) {
                continue;
            }
            for content in op["requestBody"]["content"]
                .as_object()
                .into_iter()
                .flatten()
            {
                instants(
                    &doc,
                    "inline",
                    &content.1["schema"],
                    &mut BTreeSet::new(),
                    &mut found,
                );
            }
        }
    }
    let listed: BTreeSet<String> = ENTERED.iter().map(ToString::to_string).collect();
    assert_eq!(found, listed);
}

fn read<T: DeserializeOwned>(body: Value) -> T {
    serde_json::from_value(body).unwrap()
}

#[test]
fn each_of_them_reads_now_as_the_one_instant_the_request_was_received() {
    let at: Timestamp = "2026-11-03T09:30:00Z".parse().unwrap();
    let id = Uuid::new_v4();
    with_received(at, || {
        let absence: patient_administration_system::absences::NewAbsence = read(json!({
            "owner_kind": "practitioner", "owner_id": id, "starts_at": "Now", "ends_at": "now"}));
        assert_eq!((absence.starts_at, absence.ends_at), (at, at));
        let series: handlers_series::CreateSeriesBody = read(json!({
            "person_id": id, "service_type": "s", "start_datetime": "now",
            "duration_minutes": 30,
            "rule": {"frequency": "weekly", "interval": 1, "end": {"kind": "until", "until": "now"}}}));
        assert_eq!(series.start_datetime, at);
        assert!(matches!(series.rule.end, RecurrenceEnd::Until { until } if until == at));
        let open: handlers_pifu::OpenBody = read(json!({
            "service_type": "s", "opened_by": "a", "conditions": "call us if it returns", "expires_at": "now"}));
        assert_eq!(open.expires_at, at);
        let review: handlers_pifu::ReviewBody =
            read(json!({"decision": "extend", "reviewed_by": "a", "expires_at": "now"}));
        assert_eq!(review.expires_at, Some(at));
        let grant: handlers_proxy::GrantBody = read(json!({
            "proxy_person_id": id, "relationship": "parent", "basis": "consent",
            "scopes": ["receive"], "expires_at": "now", "recorded_by": "a"}));
        assert_eq!(grant.expires_at, at);
        let receipt: handlers_receipts::ReceiptBody = read(
            json!({"carrier": "c", "receipt_id": "r", "letter_id": id, "event": "delivered", "occurred_at": "now"}),
        );
        assert_eq!(receipt.occurred_at, Some(at));
        let referral: handlers_referrals::CreateBody = read(json!({
            "person_id": id, "source": "gp", "target_service": "s", "received_at": "now"}));
        assert_eq!(referral.received_at, Some(at));
        let triage: handlers_triage::TriageBody = read(
            json!({"triage_system": "mts", "category": "3", "assessed_by": "a", "assessed_at": "now"}),
        );
        assert_eq!(triage.assessed_at, Some(at));
        let seen: handlers_triage::FirstContactBody =
            read(json!({"seen_by": "a", "seen_at": "now"}));
        assert_eq!(seen.seen_at, Some(at));
        let admit: handlers_adt::AdmitBody =
            read(json!({"person_id": id, "bed_id": id, "admitted_at": "now"}));
        assert_eq!(admit.admitted_at, Some(at));
        let transfer: handlers_adt::TransferBody =
            read(json!({"new_bed_id": id, "transferred_at": "now"}));
        assert_eq!(transfer.transferred_at, Some(at));
        let discharge: handlers_adt::DischargeBody = read(json!({"discharged_at": "now"}));
        assert_eq!(discharge.discharged_at, Some(at));
        // Left out is still left out.
        let seen: handlers_triage::FirstContactBody = read(json!({"seen_by": "a"}));
        assert_eq!(seen.seen_at, None);
        let text: patient_administration_system::inbound::InboundText = read(json!({
            "message_id": "m", "from": "+447700900000", "body": "yes", "received_at": "now"}));
        assert_eq!(text.received_at, Some(at));
        let reply: patient_administration_system::writeback::ReplyRequest = read(
            json!({"message_id": "m", "action": "confirm", "appointment_id": id, "person_id": id, "received_at": "now"}),
        );
        assert_eq!(reply.received_at, Some(at));
        // From another system: a CSV batch and an HL7 v2 date-time.
        let rows = patient_administration_system::api::rest::handlers_writeback::parse_csv(
            format!(
                "message_id,action,appointment_id,person_id,received_at\nm1,confirm,{id},{id},now\nm2,confirm,{id},{id},\n"
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(rows[0].received_at, Some(at));
        assert_eq!(rows[1].received_at, None);
        assert_eq!(
            patient_administration_system::hl7v2::pid_translation::parse_hl7_datetime("NOW"),
            Some(at)
        );
        assert_eq!(received(), at);
    });
}

async fn post(s: &AppState, path: &str, body: &Value) -> (StatusCode, String) {
    let resp = router(s.clone())
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .header("x-user-id", "ward-clerk")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn now_is_saved_as_the_utc_instant_of_receipt_even_with_no_time_zone_set() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let _zone = common::RestoreEnv::new("PAS_TIMEZONE");
    // SAFETY: the database tests run one at a time; `_zone` puts the variable back for the tests after this one.
    unsafe { std::env::remove_var("PAS_TIMEZONE") };
    let person = Uuid::new_v4();
    let before = Timestamp::now();
    let (status, body) = post(
        &s,
        "/api/referrals",
        &json!({"person_id": person, "source": "gp", "target_service": "knees", "received_at": "now"}),
    )
    .await;
    let after = Timestamp::now();
    assert!(status.is_success(), "{status} {body}");
    let saved: Timestamp =
        s.db.one(Stmt::new(
            "SELECT received_at FROM referrals WHERE person_id = $1",
            [person.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("received_at")
        .unwrap();
    let floor = Timestamp::from_microsecond(before.as_microsecond()).unwrap();
    assert!(saved >= floor && saved <= after, "{before} {saved} {after}");

    // A real time beside "now" is still a time, and still needs a zone (NFR-41).
    let (status, body) = post(
        &s,
        "/api/absences",
        &json!({"owner_kind": "practitioner", "owner_id": Uuid::new_v4(),
                "starts_at": "now", "ends_at": "2031-03-04T17:00:00Z"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("time_zone_required"), "{body}");
}
