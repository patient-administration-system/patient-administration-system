//! FR-247: everything one account did, or everything done from one address, in a window. Needs PostgreSQL:
//! `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

/// One call as `user` from `ip` (the trusted-caller headers a test may set).
async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    who: (&str, Option<&str>),
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-user-id", who.0);
    if let Some(ip) = who.1 {
        b = b.header("x-user-ip", ip);
    }
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let r = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = r.status();
    let bytes = to_bytes(r.into_body(), 1 << 22).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

fn rows(v: &Value) -> Vec<Value> {
    v["data"].as_array().cloned().unwrap_or_default()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_audit_log_can_be_asked_what_one_account_or_one_address_did() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = patient_administration_system::api::rest::router(state);
    let nurse = format!("nurse-{}", Uuid::new_v4());
    let other = format!("clerk-{}", Uuid::new_v4());
    let auditor = format!("auditor-{}", Uuid::new_v4());
    // A documentation address nobody else in this database has used.
    let tail = Uuid::new_v4().as_u128();
    let ip = format!("2001:db8::{:x}:{:x}", (tail >> 16) & 0xffff, tail & 0xffff);

    for (who, from) in [
        (nurse.as_str(), Some(ip.as_str())),
        (nurse.as_str(), None),
        (other.as_str(), Some(ip.as_str())),
        (other.as_str(), None),
    ] {
        let (status, v) = call(
            &app,
            "POST",
            "/api/waitlist",
            (who, from),
            Some(json!({
                "person_id": Uuid::new_v4(), "target_service": "fr247", "priority": "routine"
            })),
        )
        .await;
        assert!(status.is_success(), "{status} {v}");
    }

    // By account: the nurse's two changes and nobody else's.
    let (status, v) = call(
        &app,
        "GET",
        &format!("/api/audit/actor?user_id={nurse}"),
        (&auditor, None),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let by_nurse = rows(&v);
    assert_eq!(by_nurse.len(), 2, "{v}");
    assert!(by_nurse.iter().all(|r| r["user_id"] == nurse.as_str()));
    // Newest first.
    assert!(by_nurse[0]["at"].as_str() >= by_nurse[1]["at"].as_str());

    // By address, written another way: the two changes from it, whoever made them.
    let (status, v) = call(
        &app,
        "GET",
        &format!("/api/audit/actor?user_ip={}", ip.to_uppercase()),
        (&auditor, None),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let by_ip = rows(&v);
    assert_eq!(by_ip.len(), 2, "{v}");
    assert!(by_ip.iter().all(|r| r["user_ip"] == ip.as_str()));
    let who: std::collections::BTreeSet<_> = by_ip
        .iter()
        .map(|r| r["user_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(who, [nurse.clone(), other.clone()].into_iter().collect());

    // A window that ended before any of it happened holds nothing.
    let (status, v) = call(
        &app,
        "GET",
        &format!(
            "/api/audit/actor?user_id={nurse}&from=2020-01-01T00:00:00Z&to=2020-01-02T00:00:00Z"
        ),
        (&auditor, None),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(rows(&v).is_empty(), "{v}");

    // Asking is itself recorded: who asked, and about whom.
    let (_, v) = call(
        &app,
        "GET",
        &format!("/api/audit/actor?user_id={auditor}"),
        (&auditor, None),
        None,
    )
    .await;
    let asked = rows(&v);
    assert_eq!(asked.len(), 3, "the three queries above: {v}");
    assert!(asked.iter().all(|r| r["action"] == "query_actor"));
    assert!(
        asked
            .iter()
            .any(|r| r["context"]["user_id"] == nurse.as_str())
    );
    assert!(asked.iter().any(|r| r["context"]["user_ip"] == ip.as_str()));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_actor_query_that_names_nobody_or_too_long_a_time_is_refused() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = patient_administration_system::api::rest::router(state);
    for (query, why) in [
        ("", "nobody named"),
        ("?user_id=%20", "a blank account"),
        ("?user_id=a&user_ip=198.51.100.7", "both"),
        ("?user_ip=not-an-address", "not an address"),
        (
            "?user_id=a&from=2026-01-01T00:00:00Z&to=2026-03-01T00:00:00Z",
            "more than 31 days",
        ),
        (
            "?user_id=a&from=2026-01-02T00:00:00Z&to=2026-01-01T00:00:00Z",
            "a window that ends before it starts",
        ),
    ] {
        let (status, v) = call(
            &app,
            "GET",
            &format!("/api/audit/actor{query}"),
            ("auditor", None),
            None,
        )
        .await;
        assert!(status.is_client_error(), "{why}: {status} {v}");
    }
}
