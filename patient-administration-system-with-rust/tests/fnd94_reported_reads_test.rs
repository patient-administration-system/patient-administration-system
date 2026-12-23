//! FND-94: a service that shows patients on a page of its own, from data it did not get through this API, records who was
//! shown them. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::router;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_page_shown_elsewhere_leaves_the_row_a_read_here_would_have() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let who = format!("fnd94-{}", Uuid::new_v4());
    let post = async |body: Value| {
        app.clone()
            .oneshot(
                Request::post("/api/audit/reads")
                    .header("content-type", "application/json")
                    .header("x-user-id", &who)
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    };
    let rows = async || -> Vec<(String, Uuid, Value)> {
        state
            .db
            .all(Stmt::new(
                "SELECT entity_type, entity_id, context FROM audit_log \
                 WHERE user_id = $1 AND action = 'read' ORDER BY at, id",
                [who.clone().into()],
            ))
            .await
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r.col("entity_type").unwrap(),
                    r.col("entity_id").unwrap(),
                    r.col("context").unwrap(),
                )
            })
            .collect()
    };

    // What is refused leaves nothing: an id or a query in the page, and a body that says neither whom nor how many.
    let patient = Uuid::new_v4();
    for bad in [
        json!({ "page": format!("/patients/{patient}"), "person_id": patient }),
        json!({ "page": "/patients?q=ada", "returned": 3 }),
        json!({ "page": "patients", "returned": 3 }),
        json!({ "page": "/pa tients", "returned": 3 }),
        json!({ "page": format!("/{}", "x".repeat(200)), "returned": 3 }),
        json!({ "page": "/patients" }),
        json!({ "page": "/patients", "returned": 0 }),
        json!({ "page": "/patients", "returned": 2, "person_id": patient }),
    ] {
        assert_eq!(post(bad.clone()).await, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert!(rows().await.is_empty());

    let one = json!({ "page": "/patients/{id}", "person_id": patient });
    assert_eq!(post(one).await, StatusCode::OK);
    let list = json!({ "page": "/rtt", "returned": 500 });
    assert_eq!(post(list).await, StatusCode::OK);
    let mut found = rows().await;
    found.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        found,
        [
            (
                "patient".to_string(),
                patient,
                json!({ "route": "/patients/{id}", "reported": true })
            ),
            (
                "patient_search".to_string(),
                Uuid::nil(),
                json!({ "route": "/rtt", "reported": true, "returned": 500 })
            ),
        ]
    );
}
