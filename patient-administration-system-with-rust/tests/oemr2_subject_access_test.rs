//! OEMR-2 (FR-238): a subject access export of everything PAS holds about one person. Another person's rows never
//! appear, a credential column is left out, a person named as someone else's proxy sees that row, and the export is
//! audited with its count. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::router;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use tower::ServiceExt;
use uuid::Uuid;

/// A few rows about `person`, across tables reached directly, by subject and by credential.
async fn rows_about(db: &Pool, person: Uuid) {
    for stmt in [
        Stmt::new(
            "INSERT INTO support_flags (id, person_id, kind, created_by) VALUES ($1, $2, 'needs_support_call', 'test')",
            [Uuid::new_v4().into(), person.into()],
        ),
        Stmt::new(
            "INSERT INTO message_optouts (id, subject, channel, source) VALUES ($1, $2, 'sms', 'staff')",
            [Uuid::new_v4().into(), format!("person:{person}").into()],
        ),
        Stmt::new(
            "INSERT INTO transport_eligibility (person_id, eligible_by, basis) VALUES ($1, 'test', 'mobility')",
            [person.into()],
        ),
        Stmt::new(
            "INSERT INTO reply_tokens (token_hash, appointment_id, person_id, expires_at) \
             VALUES ($1, $2, $3, now() + interval '1 day')",
            [
                format!("{}{}", person.simple(), Uuid::new_v4().simple()).into(),
                Uuid::new_v4().into(),
                person.into(),
            ],
        ),
    ] {
        db.run(stmt).await.expect("insert");
    }
}

async fn proxy(db: &Pool, patient: Uuid, proxy: Uuid) {
    db.run(Stmt::new(
        "INSERT INTO proxy_authorities (id, person_id, proxy_person_id, relationship, basis, scopes, recorded_by, \
         recorded_at, expires_at) VALUES ($1, $2, $3, 'carer', 'patient_consent', ARRAY['receive'], 'test', now(), \
         now() + interval '1 day')",
        [Uuid::new_v4().into(), patient.into(), proxy.into()],
    ))
    .await
    .expect("proxy");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_export_holds_the_persons_rows_and_never_anyone_elses() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let (me, other, cared_for, carer) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    rows_about(&state.db, me).await;
    rows_about(&state.db, other).await;
    // I act for someone; someone else acts for the other person.
    proxy(&state.db, cared_for, me).await;
    proxy(&state.db, other, carer).await;

    let res = app
        .clone()
        .oneshot(
            Request::get(format!("/api/patients/{me}/subject-access"))
                .header("x-user-id", "ig-officer")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = to_bytes(res.into_body(), 64 << 20).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    let data = &body["data"];

    assert_eq!(data["person_id"], me.to_string());
    for table in [
        "support_flags",
        "message_optouts",
        "transport_eligibility",
        "reply_tokens",
        "proxy_authorities_as_proxy",
    ] {
        assert_eq!(
            data["counts"][table], 1,
            "{table}: {}",
            data["tables"][table]
        );
    }
    assert_eq!(data["counts"]["proxy_authorities"], 0);
    assert_eq!(
        data["tables"]["proxy_authorities_as_proxy"][0]["person_id"],
        cared_for.to_string()
    );
    // The credential is not a record about the person.
    assert!(
        data["tables"]["reply_tokens"][0]
            .get("token_hash")
            .is_none()
    );
    assert!(
        !text.contains(&me.simple().to_string()),
        "a token hash leaked"
    );
    assert_eq!(data["withheld_columns"]["reply_tokens"][0], "token_hash");
    // Every table the export reads answers, empty or not.
    assert_eq!(
        data["tables"].as_object().unwrap().len(),
        patient_administration_system::subject_access::SOURCES.len()
    );
    assert!(
        data["not_exported"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["reason"].as_str().is_some_and(|r| !r.is_empty()))
    );

    // Nobody else's rows, by id or by subject.
    for stranger in [other, carer] {
        assert!(
            !text.contains(&stranger.to_string()),
            "{stranger} appears in the export"
        );
    }

    // Audited as an export, with its count.
    let row = state
        .db
        .one(Stmt::new(
            "SELECT user_id, context FROM audit_log WHERE entity_type = 'patient' AND entity_id = $1 AND action = 'export'",
            [me.into()],
        ))
        .await
        .unwrap()
        .expect("an export row");
    assert_eq!(
        row.col::<Option<String>>("user_id").unwrap().as_deref(),
        Some("ig-officer")
    );
    let context: serde_json::Value = row.col("context").unwrap();
    assert_eq!(context["total"], data["total"]);
    assert_eq!(context["counts"]["support_flags"], 1);
    assert!(
        context["counts"].get("appointments").is_none(),
        "only tables that held something"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_person_with_nothing_held_gets_every_table_empty() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let nobody = Uuid::new_v4();
    let export = patient_administration_system::subject_access::export(&state.db, nobody)
        .await
        .expect("every source statement runs against the schema");
    assert_eq!(export["total"], 0);
    for (table, rows) in export["tables"].as_object().unwrap() {
        assert_eq!(rows.as_array().map(Vec::len), Some(0), "{table}");
    }
}
