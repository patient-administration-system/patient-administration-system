//! TSC-6 for FHIR Coverage: `GET /fhir/Coverage?_lastUpdated=…` gives the coverages changed in a window, oldest
//! change first, a page at a time, each with `meta.lastUpdated`; cancelling one moves it. Needs PostgreSQL:
//! `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::fhir::fhir_router;
use patient_administration_system::db::repositories::coverage::CoverageRepository;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use patient_administration_system::models::coverage::CoverageStatus;
use tower::ServiceExt;
use uuid::Uuid;

/// A day of its own in the past, so no other test's rows are in the window.
fn window() -> (Timestamp, Timestamp) {
    let day = i64::try_from(Uuid::new_v4().as_u128() % 10_000).unwrap();
    let since = Timestamp::from_second(946_684_800).unwrap() + SignedDuration::from_hours(day * 24);
    (since, since + SignedDuration::from_hours(24))
}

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

/// A new patient's coverage, last changed at `changed`.
async fn coverage(db: &Pool, changed: Timestamp) -> Uuid {
    let id = Uuid::new_v4();
    db.run(Stmt::new(
        "INSERT INTO coverages (id, person_id, status, kind, payor_name, policy_number, relationship, start_date, \
           created_at, updated_at) \
         VALUES ($1, $2, 'active', 'insurance', 'Payer', $3, 'self', '2026-01-01', $4, $4)",
        [
            id.into(),
            Uuid::new_v4().into(),
            id.to_string().into(),
            changed.into(),
        ],
    ))
    .await
    .unwrap();
    id
}

/// The resources the walk from `first` returns, following `next` links.
async fn walk(app: &axum::Router, first: String) -> Vec<serde_json::Value> {
    let mut next = Some(first);
    let mut seen = Vec::new();
    while let Some(uri) = next.take() {
        let (st, b) = get(app, &uri).await;
        assert_eq!(st, StatusCode::OK, "{b}");
        assert_eq!(b["type"], "searchset");
        for e in b["entry"].as_array().unwrap() {
            let r = &e["resource"];
            assert_eq!(r["resourceType"], "Coverage");
            assert!(r["meta"]["lastUpdated"].is_string(), "{r}");
            seen.push(r.clone());
        }
        next = b["link"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["relation"] == "next")
            .map(|l| {
                let url = l["url"].as_str().unwrap();
                url[url.find("/fhir/").unwrap()..].to_string()
            });
        assert!(seen.len() <= 10, "the walk ends");
    }
    seen
}

fn ids(found: &[serde_json::Value]) -> Vec<String> {
    found
        .iter()
        .map(|f| f["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_fhir_poll_walks_the_coverages_changed_in_a_window_oldest_first() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let (since, before) = window();
    let h = |n: i64| since + SignedDuration::from_hours(n);
    let _earlier = coverage(&db, since - SignedDuration::from_secs(1)).await;
    let late = coverage(&db, h(5)).await;
    let early = coverage(&db, h(1)).await;
    let middle = coverage(&db, h(3)).await;
    let _later = coverage(&db, before).await;

    let fhir = fhir_router(state);
    let seen = walk(
        &fhir,
        format!("/fhir/Coverage?_lastUpdated=ge{since}&_lastUpdated=lt{before}&_count=1"),
    )
    .await;
    assert_eq!(ids(&seen), [early, middle, late].map(|u| u.to_string()));

    let seen = walk(
        &fhir,
        format!(
            "/fhir/Coverage?_lastUpdated=gt{}&_lastUpdated=le{}",
            h(1),
            h(5)
        ),
    )
    .await;
    assert_eq!(ids(&seen), [middle, late].map(|u| u.to_string()));

    for bad in [
        "/fhir/Coverage",
        "/fhir/Coverage?_lastUpdated=lt2026-01-01",
        "/fhir/Coverage?_lastUpdated=ge2026-01-01&_count=501",
        "/fhir/Coverage?_lastUpdated=ge2026-01-01&patient=Patient/x",
    ] {
        let (st, b) = get(&fhir, bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {b}");
        assert_eq!(b["resourceType"], "OperationOutcome");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn cancelling_a_coverage_moves_it_into_the_poll_of_now() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let (since, before) = window();
    let id = coverage(&db, since + SignedDuration::from_hours(2)).await;
    let cancelled_from = Timestamp::now() - SignedDuration::from_secs(5);
    CoverageRepository::set_status(&db, id, CoverageStatus::Cancelled)
        .await
        .unwrap();

    let fhir = fhir_router(state);
    let old = walk(
        &fhir,
        format!("/fhir/Coverage?_lastUpdated=ge{since}&_lastUpdated=lt{before}"),
    )
    .await;
    assert!(
        !ids(&old).contains(&id.to_string()),
        "it left the old window"
    );
    let now = walk(
        &fhir,
        format!("/fhir/Coverage?_lastUpdated=ge{cancelled_from}&_count=500"),
    )
    .await;
    let found = now
        .iter()
        .find(|f| f["id"] == id.to_string())
        .expect("cancelling it is a change a poll sees");
    assert_eq!(found["status"], "cancelled");
}
