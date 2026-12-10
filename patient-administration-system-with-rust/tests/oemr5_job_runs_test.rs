//! OEMR-5 (FR-241): each background job's run is recorded where every replica can read it; a failed run shows as
//! failed with no error text reaching a client; a job not succeeding for twice its interval degrades `/api/health`.
//! Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use std::time::Duration;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::router;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::jobs::{Outcome, run_recorded};
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

async fn get(app: &Router, uri: &str) -> (String, Value) {
    let res = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{uri}");
    let text =
        String::from_utf8(to_bytes(res.into_body(), 16 << 20).await.unwrap().to_vec()).unwrap();
    let v = serde_json::from_str(&text).unwrap();
    (text, v)
}

fn job<'a>(list: &'a Value, name: &str) -> &'a Value {
    list["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["name"] == name)
        .unwrap_or_else(|| panic!("{name} not in {list}"))
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_run_is_recorded_a_failure_shows_without_its_error_and_a_stale_job_degrades_health() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let app = router(state);
    let name = format!("oemr5-{}", Uuid::new_v4().simple());
    let every = Some(Duration::from_secs(1));

    // A run that works.
    assert_eq!(
        run_recorded(&db, &name, every, || async { Ok(()) }).await,
        Outcome::Ran
    );
    let (_, list) = get(&app, "/api/admin/jobs").await;
    let j = job(&list, &name);
    assert_eq!(j["last_outcome"], "ran");
    assert_eq!(j["runs"], 1);
    assert_eq!(j["failures"], 0);
    assert_eq!(j["every_seconds"], 1);
    assert_eq!(j["running"], false);
    assert_eq!(j["stale"], false);
    assert!(j["last_success_at"].is_string() && j["last_finished_at"].is_string());

    // A run that fails: recorded as failed, its error kept from the client.
    let outcome = run_recorded(&db, &name, every, || async {
        Err(patient_administration_system::Error::internal(
            "SECRET-ERROR-TEXT at db host",
        ))
    })
    .await;
    assert_eq!(outcome, Outcome::Failed);
    let (text, list) = get(&app, "/api/admin/jobs").await;
    let j = job(&list, &name);
    assert_eq!(j["last_outcome"], "failed");
    assert_eq!(j["runs"], 2);
    assert_eq!(j["failures"], 1);
    assert!(
        !text.contains("SECRET-ERROR-TEXT"),
        "the error reached the client"
    );

    // This process runs the job, and it has not succeeded for an hour: health says so.
    patient_administration_system::metrics::job_registered(&name, Duration::from_secs(1));
    let (_, health) = get(&app, "/api/health").await;
    assert!(
        !health["data"]["stale_jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == name.as_str()),
        "{health}"
    );
    db.run(Stmt::new(
        "UPDATE job_leases SET last_success_at = now() - interval '1 hour' WHERE name = $1",
        [name.clone().into()],
    ))
    .await
    .unwrap();
    let (_, health) = get(&app, "/api/health").await;
    assert_eq!(health["data"]["status"], "degraded", "{health}");
    assert!(
        health["data"]["stale_jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == name.as_str())
    );
    let (_, list) = get(&app, "/api/admin/jobs").await;
    assert_eq!(job(&list, &name)["stale"], true);

    // A stale job this process does not run is not its to report.
    let elsewhere = format!("oemr5-{}", Uuid::new_v4().simple());
    run_recorded(&db, &elsewhere, every, || async { Ok(()) }).await;
    db.run(Stmt::new(
        "UPDATE job_leases SET last_success_at = now() - interval '1 hour' WHERE name = $1",
        [elsewhere.clone().into()],
    ))
    .await
    .unwrap();
    let (_, health) = get(&app, "/api/health").await;
    assert!(
        !health["data"]["stale_jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == elsewhere.as_str())
    );
}
