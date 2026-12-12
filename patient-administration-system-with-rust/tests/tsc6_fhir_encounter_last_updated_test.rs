//! TSC-6 for FHIR Encounter: `GET /fhir/Encounter?_lastUpdated=…` gives the encounters changed in a window, oldest
//! change first, a page at a time, each with `meta.lastUpdated`. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::fhir::fhir_router;
use patient_administration_system::db::repositories::encounter::EncounterRepository;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use patient_administration_system::models::encounter::{Encounter, EncounterClass};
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

async fn encounter(db: &Pool, changed: Timestamp) -> Uuid {
    let e = Encounter::new(Uuid::new_v4(), EncounterClass::Outpatient);
    EncounterRepository::create(db, &e).await.unwrap();
    db.run(Stmt::new(
        "UPDATE encounters SET updated_at = $2 WHERE id = $1",
        [e.id.into(), changed.into()],
    ))
    .await
    .unwrap();
    e.id
}

/// Every id the walk from `first` returns, following `next` links.
async fn walk(app: &axum::Router, first: String) -> Vec<String> {
    let mut next = Some(first);
    let mut seen = Vec::new();
    while let Some(uri) = next.take() {
        let (st, b) = get(app, &uri).await;
        assert_eq!(st, StatusCode::OK, "{b}");
        assert_eq!(b["type"], "searchset");
        for e in b["entry"].as_array().unwrap() {
            let r = &e["resource"];
            assert_eq!(r["resourceType"], "Encounter");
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
async fn a_fhir_poll_walks_the_encounters_changed_in_a_window_oldest_first() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let (since, before) = window();
    let h = |n: i64| since + SignedDuration::from_hours(n);
    let _earlier = encounter(&db, since - SignedDuration::from_secs(1)).await;
    let late = encounter(&db, h(5)).await;
    let early = encounter(&db, h(1)).await;
    let middle = encounter(&db, h(3)).await;
    let _later = encounter(&db, before).await;

    let fhir = fhir_router(state);
    let seen = walk(
        &fhir,
        format!("/fhir/Encounter?_lastUpdated=ge{since}&_lastUpdated=lt{before}&_count=1"),
    )
    .await;
    assert_eq!(seen, [early, middle, late].map(|u| u.to_string()));

    // gt and le move each bound by a microsecond.
    let seen = walk(
        &fhir,
        format!(
            "/fhir/Encounter?_lastUpdated=gt{}&_lastUpdated=le{}",
            h(1),
            h(5)
        ),
    )
    .await;
    assert_eq!(seen, [middle, late].map(|u| u.to_string()));

    for bad in [
        "/fhir/Encounter",
        "/fhir/Encounter?_lastUpdated=lt2026-01-01",
        "/fhir/Encounter?_lastUpdated=ge2026-01-01&_count=501",
        "/fhir/Encounter?_lastUpdated=ge2026-01-01&subject=Patient/x",
    ] {
        let (st, b) = get(&fhir, bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {b}");
        assert_eq!(b["resourceType"], "OperationOutcome");
        if bad.contains("subject") {
            assert!(
                b.to_string()
                    .contains("Encounter search does not support subject"),
                "{b}"
            );
        }
    }
}
