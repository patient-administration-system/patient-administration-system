//! FR-254 (OFH-3): a held patient's records are never cleared for disposal, and a disposition cannot be edited.
//! Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

async fn state() -> AppState {
    common::build_state(&common::database_url().unwrap()).await
}

async fn call(
    s: &AppState,
    method: &str,
    uri: &str,
    who: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(who) = who {
        b = b.header("x-user-id", who);
    }
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let app = patient_administration_system::api::rest::router(s.clone());
    let r = app.oneshot(b.body(body).unwrap()).await.unwrap();
    let status = r.status();
    let bytes = to_bytes(r.into_body(), 1 << 22).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn hold(s: &AppState, person: Uuid, reason: &str) -> String {
    let (st, v) = call(
        s,
        "POST",
        &format!("/api/patients/{person}/record-holds"),
        Some("records-manager"),
        Some(json!({ "reason": reason })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["placed_by"], "records-manager");
    assert_eq!(v["data"]["reason"], reason.trim());
    v["data"]["id"].as_str().unwrap().to_string()
}

async fn release(s: &AppState, id: &str) -> (StatusCode, Value) {
    call(
        s,
        "POST",
        &format!("/api/record-holds/{id}/release"),
        Some("second-manager"),
        Some(json!({ "reason": "inquiry closed" })),
    )
    .await
}

async fn decide(
    s: &AppState,
    person: Uuid,
    class: &str,
    decision: &str,
    cutoff: &str,
) -> (StatusCode, Value) {
    call(
        s,
        "POST",
        &format!("/api/patients/{person}/retention-dispositions"),
        Some("records-manager"),
        Some(json!({ "record_class": class, "decision": decision, "cutoff": cutoff, "reason": "period ended" })),
    )
    .await
}

/// The classes of this patient's records that are cleared for disposal, from every page of the list.
async fn cleared(s: &AppState, person: Uuid) -> Vec<String> {
    let mut uri = "/api/retention-dispositions/cleared?limit=500".to_string();
    let mut found = Vec::new();
    loop {
        let (st, v) = call(s, "GET", &uri, Some("records-manager"), None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        for d in v["data"].as_array().unwrap() {
            if d["person_id"] == person.to_string() {
                found.push(d["record_class"].as_str().unwrap().to_string());
            }
        }
        match v["meta"]["next"].as_str() {
            Some(next) => uri = next.to_string(),
            None => break,
        }
    }
    found.sort();
    found
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_held_patient_is_never_cleared_for_disposal() {
    let s = state().await;
    let (person, other) = (Uuid::new_v4(), Uuid::new_v4());

    // Decided before any hold: both patients are cleared.
    for p in [person, other] {
        let (st, v) = decide(&s, p, "billing", "dispose", "2010-12-31").await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(cleared(&s, p).await, ["billing"]);
    }

    // A hold placed afterwards takes that patient, and nobody else, off the list.
    let first = hold(&s, person, "  public inquiry ").await;
    let second = hold(&s, person, "claim").await;
    assert!(cleared(&s, person).await.is_empty());
    assert_eq!(cleared(&s, other).await, ["billing"]);

    // While held, no further disposal can be decided; a decision to keep can.
    let (st, v) = decide(&s, person, "record", "dispose", "2010-12-31").await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("on hold"), "{v}");
    let (st, _) = decide(&s, person, "message", "keep", "2010-12-31").await;
    assert_eq!(st, StatusCode::OK);

    // Releasing one of two holds changes nothing; releasing the last one does. A hold is released once.
    let (st, v) = release(&s, &first).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["released_by"], "second-manager");
    assert_eq!(v["data"]["release_reason"], "inquiry closed");
    assert!(cleared(&s, person).await.is_empty());
    assert_eq!(release(&s, &first).await.0, StatusCode::NOT_FOUND);
    assert_eq!(release(&s, &second).await.0, StatusCode::OK);
    assert_eq!(cleared(&s, person).await, ["billing"]);

    // The latest decision for a class is the one that counts.
    let (st, _) = decide(&s, person, "billing", "keep", "2010-12-31").await;
    assert_eq!(st, StatusCode::OK);
    assert!(cleared(&s, person).await.is_empty());

    // Both releases, both holds and every decision are in the audit log.
    for (entity, action, want) in [
        ("record_hold", "place", 2),
        ("record_hold", "release", 2),
        ("retention_disposition", "decide", 3),
    ] {
        let n = s
            .db
            .count(Stmt::new(
                "SELECT count(*) AS n FROM audit_log WHERE entity_type = $1 AND action = $2 AND new_value->>'person_id' = $3",
                [entity.into(), action.into(), person.to_string().into()],
            ))
            .await
            .unwrap();
        assert_eq!(n, want, "{entity} {action}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_disposition_cannot_be_edited_or_removed() {
    let s = state().await;
    let person = Uuid::new_v4();
    let (st, v) = decide(&s, person, "record", "keep", "2012-06-30").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id: Uuid = v["data"]["id"].as_str().unwrap().parse().unwrap();
    for sql in [
        "UPDATE retention_dispositions SET decision = 'dispose' WHERE id = $1",
        "UPDATE retention_dispositions SET person_id = gen_random_uuid(), cutoff = '2020-01-01' WHERE id = $1",
        "DELETE FROM retention_dispositions WHERE id = $1",
    ] {
        let e = s.db.run(Stmt::new(sql, [id.into()])).await.unwrap_err();
        assert!(format!("{e:?}").contains("append-only"), "{sql}: {e:?}");
    }
    let e =
        s.db.run(Stmt::text("TRUNCATE retention_dispositions"))
            .await
            .unwrap_err();
    assert!(format!("{e:?}").contains("append-only"), "{e:?}");
    let (st, v) = call(
        &s,
        "GET",
        &format!("/api/patients/{person}/retention-dispositions"),
        Some("records-manager"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["data"].as_array().unwrap().len(), 1);
    assert_eq!(v["data"][0]["decision"], "keep");
    assert_eq!(v["data"][0]["cutoff"], "2012-06-30");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_hold_and_a_decision_need_a_person_a_reason_and_a_past_cutoff() {
    let s = state().await;
    let person = Uuid::new_v4();
    let holds = format!("/api/patients/{person}/record-holds");
    let (st, v) = call(&s, "POST", &holds, None, Some(json!({ "reason": "claim" }))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "no identity: {v}");
    for reason in [" ", &"x".repeat(501)] {
        let (st, v) = call(
            &s,
            "POST",
            &holds,
            Some("m"),
            Some(json!({ "reason": reason })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    }
    let today = s
        .clock
        .now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    let tomorrow = today.tomorrow().unwrap().to_string();
    let (st, v) = decide(&s, person, "record", "keep", &tomorrow).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = decide(&s, person, "record", "keep", &today.to_string()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // The audit log cannot be disposed of, so it is not a class.
    let (st, v) = decide(&s, person, "audit", "dispose", "2010-12-31").await;
    assert!(st.is_client_error(), "{st} {v}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn live_holds_are_listed_and_released_ones_stay_on_the_patient() {
    let s = state().await;
    let person = Uuid::new_v4();
    let gone = hold(&s, person, "complaint").await;
    let live = hold(&s, person, "claim").await;
    assert_eq!(release(&s, &gone).await.0, StatusCode::OK);

    let uri = format!("/api/patients/{person}/record-holds");
    let (st, v) = call(&s, "GET", &uri, Some("m"), None).await;
    assert_eq!(st, StatusCode::OK);
    let ids: Vec<_> = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [live.as_str(), gone.as_str()], "live first");

    let mut uri = "/api/record-holds?limit=500".to_string();
    let mut all = Vec::new();
    loop {
        let (st, v) = call(&s, "GET", &uri, Some("m"), None).await;
        assert_eq!(st, StatusCode::OK);
        all.extend(
            v["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h["id"].as_str().unwrap().to_string()),
        );
        match v["meta"]["next"].as_str() {
            Some(next) => uri = next.to_string(),
            None => break,
        }
    }
    assert!(all.contains(&live));
    assert!(!all.contains(&gone));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_merge_moves_holds_and_decisions_to_the_surviving_patient() {
    let s = state().await;
    let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
    assert_eq!(
        decide(&s, new, "billing", "dispose", "2010-12-31").await.0,
        StatusCode::OK
    );
    assert_eq!(
        decide(&s, old, "message", "dispose", "2010-12-31").await.0,
        StatusCode::OK
    );
    hold(&s, old, "claim").await;
    assert_eq!(cleared(&s, new).await, ["billing"]);
    // What the person-merge webhook runs on each of its tables (`PLAIN_PERSON_TABLES`).
    for table in ["record_holds", "retention_dispositions"] {
        s.db.run(Stmt::new(
            format!("UPDATE {table} SET person_id = $1 WHERE person_id = $2"),
            [new.into(), old.into()],
        ))
        .await
        .unwrap();
    }
    // The hold came too, so nothing of the surviving patient is cleared.
    assert!(cleared(&s, new).await.is_empty());
    let r =
        s.db.one(Stmt::new(
            "SELECT count(*) AS n FROM retention_dispositions WHERE person_id = $1",
            [new.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r.col::<i64>("n").unwrap(), 2);
}
