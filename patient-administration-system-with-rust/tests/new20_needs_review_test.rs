//! NEW-20: reviewing a patient's communication needs (Accessible Information Standard, step six). Needs
//! PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::Timestamp;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::needs_review::NeedsReviewService;
use tower::ServiceExt;
use uuid::Uuid;

async fn profile(db: &patient_administration_system::db::sql::Pool, needs: &[&str]) -> Uuid {
    let id = Uuid::new_v4();
    let needs: Vec<String> = needs.iter().map(|s| s.to_string()).collect();
    db.run(Stmt::new("INSERT INTO patient_communication_profiles (person_id, accessibility_needs) VALUES ($1, $2)",
        [id.into(), needs.into()],
    ))
    .await
    .unwrap();
    id
}

async fn is_due(svc: &NeedsReviewService, person: Uuid, months: u32) -> bool {
    svc.due(Timestamp::now(), months, 501)
        .await
        .unwrap()
        .iter()
        .any(|d| d.person_id == person)
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn needs_are_due_for_review_until_a_named_person_reviews_them_and_again_after_the_period() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let svc = NeedsReviewService::new(state.db.clone());
    let with_needs = profile(&state.db, &["large_print"]).await;
    let without = profile(&state.db, &[]).await;

    assert!(is_due(&svc, with_needs, 12).await, "never reviewed: due");
    assert!(
        !is_due(&svc, without, 12).await,
        "no needs recorded: nothing to review"
    );

    assert!(
        svc.record_review(with_needs, " ", Timestamp::now(), &UserContext::system())
            .await
            .is_err(),
        "a named person is required"
    );
    assert!(
        is_due(&svc, with_needs, 12).await,
        "a refused review changes nothing"
    );

    svc.record_review(
        with_needs,
        "Outpatient nurse",
        Timestamp::now(),
        &UserContext::system(),
    )
    .await
    .unwrap();
    assert!(!is_due(&svc, with_needs, 12).await, "reviewed now: not due");

    // Thirteen months later the review is out of date again.
    svc.record_review(
        with_needs,
        "Outpatient nurse",
        Timestamp::now() - patient_administration_system::time::days(400),
        &UserContext::system(),
    )
    .await
    .unwrap();
    assert!(
        is_due(&svc, with_needs, 12).await,
        "reviewed 13 months ago: due"
    );
    assert!(
        !is_due(&svc, with_needs, 24).await,
        "within a 24-month period: not due"
    );

    let audit = state
        .db
        .one(Stmt::new(
            "SELECT count(*) AS n FROM audit_log WHERE entity_id = $1 AND action = 'review_needs'",
            [with_needs.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(audit.col::<i64>("n").unwrap(), 2, "each review is audited");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_review_needs_a_profile_and_a_sensible_period() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let svc = NeedsReviewService::new(state.db.clone());
    assert!(
        svc.record_review(
            Uuid::new_v4(),
            "Outpatient nurse",
            Timestamp::now(),
            &UserContext::system()
        )
        .await
        .is_err()
    );
    assert!(svc.due(Timestamp::now(), 0, 10).await.is_err());
    assert!(svc.due(Timestamp::now(), 121, 10).await.is_err());
}

async fn http(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut request = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(v) => {
            request = request.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_endpoints_list_the_patients_due_and_record_a_review() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let person = profile(&state.db, &["large_print"]).await;
    let app = patient_administration_system::api::rest::router(state);
    let review = format!("/api/patients/{person}/communication-needs/review");

    let (status, body) = http(
        &app,
        "GET",
        "/api/communication-needs/due-review?limit=100",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = http(
        &app,
        "GET",
        "/api/communication-needs/due-review?months=0",
        None,
    )
    .await;
    assert!(status.is_client_error(), "{body}");
    let (status, _) = http(
        &app,
        "GET",
        "/api/communication-needs/due-review?limit=lots",
        None,
    )
    .await;
    assert!(status.is_client_error());

    let (status, _) = http(
        &app,
        "POST",
        &review,
        Some(serde_json::json!({ "reviewed_by": " " })),
    )
    .await;
    assert!(status.is_client_error(), "a named person is required");
    let (status, body) = http(
        &app,
        "POST",
        &review,
        Some(serde_json::json!({ "reviewed_by": "Outpatient nurse" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["person_id"], person.to_string());
}
