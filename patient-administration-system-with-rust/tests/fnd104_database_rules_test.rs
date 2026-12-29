//! FND-104, FND-105, FND-106 (FR-274): what the database itself refuses, whatever the code does. Needs PostgreSQL:
//! `cargo test -- --ignored`.

use crate::common;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

/// Each rule that asks for a named person: the table, the rule, the rest of a row that needs the name, and the name's
/// column.
fn named_people() -> Vec<(&'static str, &'static str, Value, &'static str)> {
    let at = "2026-12-23T09:00:00Z";
    vec![
        (
            "follow_up_tasks",
            "follow_up_tasks_check",
            json!({"outcome": "no_answer", "closed_at": at}),
            "closed_by",
        ),
        (
            "identity_proofings",
            "identity_proofings_check",
            json!({"revoked_at": at}),
            "revoked_by",
        ),
        (
            "interpreter_requests",
            "interpreter_requests_check",
            json!({"status": "confirmed", "confirmed_at": at}),
            "confirmed_by",
        ),
        (
            "interpreter_requests",
            "interpreter_requests_check",
            json!({"status": "cancelled", "confirmed_at": at}),
            "confirmed_by",
        ),
        (
            "message_experiments",
            "message_experiments_check",
            json!({"stopped_at": at}),
            "stopped_by",
        ),
        (
            "patient_communication_profiles",
            "patient_communication_profiles_needs_review_chk",
            json!({"needs_reviewed_at": at}),
            "needs_reviewed_by",
        ),
        // Not a person, but the same mistake: a spoken or sign-language interpreter with no language.
        (
            "patient_communication_profiles",
            "patient_communication_profiles_interpreter_chk",
            json!({"interpreter_kind": "spoken"}),
            "interpreter_language",
        ),
        (
            "patient_communication_profiles",
            "patient_communication_profiles_interpreter_chk",
            json!({"interpreter_kind": "sign"}),
            "interpreter_language",
        ),
        (
            "pifu_episodes",
            "pifu_episodes_check1",
            json!({"status": "closed", "closed_at": at}),
            "closed_by",
        ),
        (
            "print_batches",
            "print_batches_check",
            json!({"sent_at": at}),
            "sent_by",
        ),
        (
            "still_needed_checks",
            "still_needed_checks_check",
            json!({"answer": "yes", "answered_at": at}),
            "recorded_by",
        ),
        (
            "support_flags",
            "support_flags_check",
            json!({"resolved_at": at, "outcome": "helped"}),
            "resolved_by",
        ),
        (
            "validation_items",
            "validation_items_check",
            json!({"state": "kept", "decided_at": at}),
            "decided_by",
        ),
        (
            "waitlist_entries",
            "waitlist_entries_clinical_priority_chk",
            json!({"clinical_priority": "P2", "clinical_priority_review_by": "2026-12-23"}),
            "clinical_priority_set_by",
        ),
        (
            "waitlist_entries",
            "waitlist_entries_follow_up_target_chk",
            json!({"follow_up_target": "2026-12-23"}),
            "follow_up_target_set_by",
        ),
    ]
}

/// Whether `rule` lets `row` through: PostgreSQL refuses a row only when the rule is false, not when it is unknown.
async fn lets_through(db: &Pool, table: &str, rule: &str, row: &Value) -> bool {
    let test: String = db
        .one(Stmt::new(
            "SELECT pg_get_expr(conbin, conrelid) AS test FROM pg_constraint WHERE conname = $1 AND conrelid = $2::text::regclass",
            [rule.into(), table.into()],
        ))
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("no rule {rule}"))
        .col("test")
        .unwrap();
    db.one(Stmt::new(
        format!(
            "SELECT ({test}) IS NOT FALSE AS passes FROM jsonb_populate_record(NULL::{table}, $1)"
        ),
        [row.clone().into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .col("passes")
    .unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_rule_that_asks_for_a_named_person_refuses_a_missing_name() {
    let db = common::build_state(&common::database_url().unwrap())
        .await
        .db;
    for (table, rule, rest, column) in named_people() {
        let with = |name: Value| {
            let mut row = rest.clone();
            row[column] = name;
            row
        };
        for (name, passes) in [
            (json!("Sister Jones"), true),
            (json!("  "), false),
            (Value::Null, false),
        ] {
            let row = with(name);
            assert_eq!(
                lets_through(&db, table, rule, &row).await,
                passes,
                "{rule}: {row}"
            );
        }
    }
}

/// A rule that measures a name that may be missing says what a missing one means, so that a new one cannot make the
/// same mistake.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_rule_that_measures_a_name_says_what_a_missing_one_means() {
    let db = common::build_state(&common::database_url().unwrap())
        .await
        .db;
    let rows = db
        .all(Stmt::text(
            "SELECT k.conname::text AS rule, a.attname::text AS col, pg_get_constraintdef(k.oid) AS def FROM pg_constraint k \
             JOIN pg_attribute a ON a.attrelid = k.conrelid AND a.attnum = ANY (k.conkey) \
             WHERE k.contype = 'c' AND NOT a.attnotnull"
                .to_string(),
        ))
        .await
        .unwrap();
    let mut silent = Vec::new();
    for r in rows {
        let (rule, col, def): (String, String, String) = (
            r.col("rule").unwrap(),
            r.col("col").unwrap(),
            r.col("def").unwrap(),
        );
        // Each measure needs its own answer: a rule can test the column in one branch and forget it in another.
        let measured = def.matches(&format!("(length(btrim({col})) > 0)")).count();
        let answered = def.matches(&format!("({col} IS NOT NULL)")).count()
            + def
                .matches(&format!("({col} IS NULL) OR (length(btrim({col})) > 0)"))
                .count();
        if measured > answered {
            silent.push(rule);
        }
    }
    // `record_holds` has a rule of its own that the three parts of a release come together.
    assert_eq!(silent, ["record_holds_released_by_check"]);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_bed_cannot_be_given_a_word_the_code_does_not_know() {
    let db = common::build_state(&common::database_url().unwrap())
        .await
        .db;
    for (word, passes) in [("cleaning", true), ("broken", false)] {
        assert_eq!(
            lets_through(&db, "beds", "beds_status_chk", &json!({"status": word})).await,
            passes,
            "{word}"
        );
    }
}

async fn send(app: &Router, method: &str, uri: &str, body: &Value) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .header("x-user-id", "fnd106")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

fn app(state: &AppState) -> Router {
    patient_administration_system::api::rest::router(state.clone()).merge(
        patient_administration_system::api::fhir::fhir_router(state.clone()),
    )
}

/// FND-106: a ward, a room and a bed under a parent that is not there are refused, with the column named, and nothing
/// is kept.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_ward_a_room_and_a_bed_need_a_parent_that_is_there() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = app(&state);
    let nowhere = Uuid::new_v4();
    for (path, parent, table, extra) in [
        (
            "/api/wards",
            "facility_id",
            "wards",
            json!({"capacity": 2, "active": true}),
        ),
        ("/api/rooms", "ward_id", "rooms", json!({"active": true})),
        (
            "/api/beds",
            "room_id",
            "beds",
            json!({"status": "available"}),
        ),
    ] {
        let id = Uuid::new_v4();
        let mut body = extra;
        for (key, value) in [
            ("id", json!(id)),
            (parent, json!(nowhere)),
            ("name", json!("Mistyped")),
            ("code", json!(id.simple().to_string())),
            ("created_at", json!("2026-12-23T09:00:00Z")),
            ("updated_at", json!("2026-12-23T09:00:00Z")),
        ] {
            body[key] = value;
        }
        let (status, text) = send(&app, "POST", path, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {text}");
        assert!(
            text.contains(&format!("{parent} names a record that does not exist")),
            "{text}"
        );
        let kept = state
            .db
            .one(Stmt::new(
                format!("SELECT 1 AS one FROM {table} WHERE id = $1"),
                [id.into()],
            ))
            .await
            .unwrap();
        assert!(kept.is_none(), "{table}");
    }
}

/// A schedule with slots cannot be deleted from under them; one without can.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_schedule_that_has_slots_is_not_deleted() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = app(&state);
    let (schedule, slot) = (Uuid::new_v4(), Uuid::new_v4());
    state
        .db
        .run(Stmt::new(
            "INSERT INTO schedules (id, owner_kind, owner_id, service_type, active, created_at, updated_at) \
             VALUES ($1, 'room', $1, 'Physiotherapy', true, now(), now())",
            [schedule.into()],
        ))
        .await
        .unwrap();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO slots (id, schedule_id, start_datetime, end_datetime, status, created_at, updated_at) \
             VALUES ($1, $2, now() + interval '9 days', now() + interval '9 days 20 minutes', 'free', now(), now())",
            [slot.into(), schedule.into()],
        ))
        .await
        .unwrap();
    let uri = format!("/fhir/Schedule/{schedule}");
    let (status, text) = send(&app, "DELETE", &uri, &json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    let (status, text) = send(&app, "DELETE", &format!("/fhir/Slot/{slot}"), &json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{text}");
    let (status, text) = send(&app, "DELETE", &uri, &json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{text}");
}
