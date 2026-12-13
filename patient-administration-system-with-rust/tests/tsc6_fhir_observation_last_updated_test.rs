//! TSC-6 for FHIR Observation: `GET /fhir/Observation?_lastUpdated=…` gives the triage categories changed in a
//! window, oldest change first, a page at a time, each with `meta.lastUpdated`. An assessment changes when it is
//! recorded and when its encounter changes (a person merge moves the encounter, changing the subject). Needs
//! PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::fhir::fhir_router;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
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

/// An emergency encounter last changed at `enc_changed` (deleted if `deleted`), with one assessment recorded at
/// `recorded`. Returns the assessment's id.
async fn assessment(db: &Pool, enc_changed: Timestamp, recorded: Timestamp, deleted: bool) -> Uuid {
    let (enc, id) = (Uuid::new_v4(), Uuid::new_v4());
    db.run(Stmt::new(
        "INSERT INTO encounters (id, person_id, class, status, period_start, created_at, updated_at, deleted_at) \
         VALUES ($1, $2, 'emergency', 'arrived', $3, $3, $3, CASE WHEN $4 THEN $3 END)",
        [enc.into(), Uuid::new_v4().into(), enc_changed.into(), deleted.into()],
    ))
    .await
    .unwrap();
    db.run(Stmt::new(
        "INSERT INTO triage_assessments (id, encounter_id, triage_system, category, assessed_by, assessed_at, created_at) \
         VALUES ($1, $2, 'mts', 'urgent', 'Nurse Okafor', $3, $3)",
        [id.into(), enc.into(), recorded.into()],
    ))
    .await
    .unwrap();
    id
}

/// The ids the walk from `first` returns, following `next` links.
async fn walk(app: &axum::Router, first: String) -> Vec<String> {
    let mut next = Some(first);
    let mut seen = Vec::new();
    while let Some(uri) = next.take() {
        let (st, b) = get(app, &uri).await;
        assert_eq!(st, StatusCode::OK, "{b}");
        assert_eq!(b["type"], "searchset");
        for e in b["entry"].as_array().unwrap() {
            let r = &e["resource"];
            assert_eq!(r["resourceType"], "Observation");
            assert!(r["meta"]["lastUpdated"].is_string(), "{r}");
            seen.push(r["id"].as_str().unwrap().to_string());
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

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_fhir_poll_walks_the_observations_changed_in_a_window_oldest_first() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let (since, before) = window();
    let h = |n: i64| since + SignedDuration::from_hours(n);
    let old = since - SignedDuration::from_hours(48);
    let _earlier = assessment(&db, old, since - SignedDuration::from_secs(1), false).await;
    let recorded = assessment(&db, old, h(1), false).await;
    // Recorded long ago, but its encounter changed inside the window (as a merge changes it).
    let moved = assessment(&db, h(3), old, false).await;
    let late = assessment(&db, old, h(5), false).await;
    let _deleted = assessment(&db, h(2), h(2), true).await;
    let _later = assessment(&db, old, before, false).await;

    let fhir = fhir_router(state);
    let seen = walk(
        &fhir,
        format!("/fhir/Observation?_lastUpdated=ge{since}&_lastUpdated=lt{before}&_count=1"),
    )
    .await;
    assert_eq!(seen, [recorded, moved, late].map(|u| u.to_string()));

    let seen = walk(
        &fhir,
        format!(
            "/fhir/Observation?_lastUpdated=gt{}&_lastUpdated=le{}",
            h(1),
            h(5)
        ),
    )
    .await;
    assert_eq!(seen, [moved, late].map(|u| u.to_string()));

    for bad in [
        "/fhir/Observation?_lastUpdated=lt2026-01-01",
        "/fhir/Observation?_lastUpdated=ge2026-01-01&_count=0",
        "/fhir/Observation?_lastUpdated=ge2026-01-01&encounter=Encounter/x",
    ] {
        let (st, b) = get(&fhir, bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {b}");
        assert_eq!(b["resourceType"], "OperationOutcome");
    }
}
