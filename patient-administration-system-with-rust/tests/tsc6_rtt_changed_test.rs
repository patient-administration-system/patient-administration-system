//! TSC-6 for RTT pathways: `GET /api/rtt?updated_since=…` lists the pathways changed in a window, oldest change
//! first, a page at a time. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::db::sql::{Conn, Stmt};
use tower::ServiceExt;
use uuid::Uuid;

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, serde_json::Value) {
    let r = app
        .clone()
        .oneshot(
            Request::get(uri.replace('+', "%2B"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = r.status();
    let b = to_bytes(r.into_body(), 4 << 20).await.unwrap();
    (status, serde_json::from_slice(&b).unwrap_or_default())
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_poll_lists_the_pathways_that_changed_in_the_window_oldest_first() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    // A day of its own in 2001.
    let day = i64::try_from(Uuid::new_v4().as_u128() % 10_000).unwrap();
    let since = Timestamp::from_second(978_307_200).unwrap() + SignedDuration::from_hours(day * 24);
    let before = since + SignedDuration::from_hours(24);
    let h = |n: i64| since + SignedDuration::from_hours(n);
    let mut ids = Vec::new();
    for changed in [
        since - SignedDuration::from_secs(1),
        h(5),
        h(1),
        h(3),
        before,
    ] {
        let id = Uuid::new_v4();
        db.run(Stmt::new(
            "INSERT INTO rtt_pathways (id, person_id, target_service, breach_weeks, status, started_at, created_at, updated_at) \
             VALUES ($1, $2, 'cardiology', 18, 'active', $3, $3, $3)",
            [id.into(), Uuid::new_v4().into(), changed.into()],
        ))
        .await
        .unwrap();
        ids.push(id);
    }
    let app = patient_administration_system::api::rest::router(state);
    let mut next = Some(format!(
        "/api/rtt?updated_since={since}&updated_before={before}&limit=1"
    ));
    let mut seen = Vec::new();
    while let Some(uri) = next.take() {
        let (st, b) = get(&app, &uri).await;
        assert_eq!(st, StatusCode::OK, "{b}");
        for r in b["data"].as_array().unwrap() {
            seen.push(r["id"].as_str().unwrap().parse::<Uuid>().unwrap());
        }
        next = b["meta"]["next"].as_str().map(str::to_string);
        assert!(seen.len() <= 5, "the walk ends");
    }
    assert_eq!(seen, vec![ids[2], ids[3], ids[1]]);

    for bad in ["/api/rtt", "/api/rtt?updated_before=2001-01-01T00:00:00Z"] {
        let (st, b) = get(&app, bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {b}");
    }
}
