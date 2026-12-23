//! HUB-8: a POST with an `Idempotency-Key` is done at most once per caller and key. Needs PostgreSQL:
//! `cargo test -- --ignored`.
use crate::common;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::sql::{Conn, Stmt, Transact};
use tower::ServiceExt;
use uuid::Uuid;

async fn post(
    s: &AppState,
    path: &str,
    caller: &str,
    key: Option<&str>,
    body: &str,
) -> (StatusCode, bool, String) {
    let mut req = Request::post(path)
        .header("content-type", "application/json")
        .header("x-user-id", caller);
    if let Some(k) = key {
        req = req.header("idempotency-key", k);
    }
    let resp = patient_administration_system::api::rest::router(s.clone())
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let replayed = resp.headers().get("idempotent-replayed").is_some();
    let text =
        String::from_utf8(to_bytes(resp.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    (status, replayed, text)
}

async fn bookings(s: &AppState, slot: Uuid) -> u64 {
    s.db.count(Stmt::new(
        "SELECT count(*) AS n FROM appointments WHERE slot_id = $1",
        [slot.into()],
    ))
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_retried_booking_with_the_same_key_books_once_and_gets_the_same_answer() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let schedule = common::new_schedule(&s.db).await;
    let slot = common::free_slot(&s.db, schedule.id, 400).await;
    let path = format!("/api/slots/{}/book", slot.id);
    let body = format!(r#"{{"person_id":"{}"}}"#, Uuid::new_v4());
    let key = Uuid::new_v4().to_string();
    let first = post(&s, &path, "hub8-a", Some(&key), &body).await;
    assert!(first.0.is_success(), "{first:?}");
    assert!(!first.1);
    let again = post(&s, &path, "hub8-a", Some(&key), &body).await;
    assert_eq!((again.0, again.1), (first.0, true), "{again:?}");
    assert_eq!(again.2, first.2, "the same answer, byte for byte");
    assert_eq!(bookings(&s, slot.id).await, 1);

    // The same key for a different request is refused, not replayed.
    let other = format!(r#"{{"person_id":"{}"}}"#, Uuid::new_v4());
    let mismatch = post(&s, &path, "hub8-a", Some(&key), &other).await;
    assert_eq!(mismatch.0, StatusCode::UNPROCESSABLE_ENTITY, "{mismatch:?}");
    assert!(!mismatch.1);

    // Another caller's key is theirs: their request runs, and finds the slot taken.
    let theirs = post(&s, &path, "hub8-b", Some(&key), &body).await;
    assert!(!theirs.1);
    assert!(theirs.0.is_client_error(), "{theirs:?}");
    assert_eq!(bookings(&s, slot.id).await, 1);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn without_a_key_nothing_changes_and_a_bad_key_is_refused() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let schedule = common::new_schedule(&s.db).await;
    let slot = common::free_slot(&s.db, schedule.id, 401).await;
    let path = format!("/api/slots/{}/book", slot.id);
    let body = format!(r#"{{"person_id":"{}"}}"#, Uuid::new_v4());
    let bad = post(&s, &path, "hub8-a", Some("has a space"), &body).await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST, "{bad:?}");
    assert_eq!(bookings(&s, slot.id).await, 0, "a bad key runs nothing");
    let plain = post(&s, &path, "hub8-a", None, &body).await;
    assert!(plain.0.is_success(), "{plain:?}");
    let plain_again = post(&s, &path, "hub8-a", None, &body).await;
    assert!(!plain_again.1);
    assert!(
        plain_again.0.is_client_error(),
        "no key: the second runs and finds the slot taken"
    );
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_key_still_running_is_a_409_and_an_old_one_is_forgotten() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let schedule = common::new_schedule(&s.db).await;
    let slot = common::free_slot(&s.db, schedule.id, 402).await;
    let path = format!("/api/slots/{}/book", slot.id);
    let body = format!(r#"{{"person_id":"{}"}}"#, Uuid::new_v4());
    let key = Uuid::new_v4().to_string();
    let sha = |b: &[u8]| -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    };
    let key_hash = sha(key.as_bytes());
    // The same request, as the layer fingerprints it: method, path and body.
    let request_hash = sha(format!("POST {path}\n{body}").as_bytes());
    s.db.run(Stmt::new(
        "INSERT INTO idempotency_keys (caller, key_sha256, request_sha256, state) VALUES ('hub8-c', $1, $2, 'processing')",
        [key_hash.clone().into(), request_hash.into()],
    ))
    .await
    .unwrap();
    // The same request while the first copy is still running: 409, and nothing runs.
    let running = post(&s, &path, "hub8-c", Some(&key), &body).await;
    assert_eq!(running.0, StatusCode::CONFLICT, "{running:?}");
    assert_eq!(bookings(&s, slot.id).await, 0);
    // Aged past 24 hours, the key is forgotten and the request runs.
    s.db.run(Stmt::new(
        "UPDATE idempotency_keys SET created_at = now() - interval '25 hours' WHERE caller = 'hub8-c' AND key_sha256 = $1",
        [key_hash.into()],
    ))
    .await
    .unwrap();
    let fresh = post(&s, &path, "hub8-c", Some(&key), &body).await;
    assert!(fresh.0.is_success(), "{fresh:?}");
    assert_eq!(bookings(&s, slot.id).await, 1);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_key_that_is_not_ascii_or_a_body_that_is_too_large_is_refused_before_anything_runs() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let schedule = common::new_schedule(&s.db).await;
    let slot = common::free_slot(&s.db, schedule.id, 403).await;
    let path = format!("/api/slots/{}/book", slot.id);
    let body = format!(r#"{{"person_id":"{}"}}"#, Uuid::new_v4());
    // A header value with a byte outside visible ASCII.
    let resp = patient_administration_system::api::rest::router(s.clone())
        .oneshot(
            Request::post(&path)
                .header("content-type", "application/json")
                .header(
                    "idempotency-key",
                    axum::http::HeaderValue::from_bytes(b"caf\xe9").unwrap(),
                )
                .body(Body::from(body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    // A body past the limit the layer will hold to fingerprint it.
    let huge = format!(
        r#"{{"person_id":"{}","pad":"{}"}}"#,
        Uuid::new_v4(),
        "x".repeat(4 * 1024 * 1024 + 1)
    );
    let key = Uuid::new_v4().to_string();
    let too_big = post(&s, &path, "hub8-d", Some(&key), &huge).await;
    assert_eq!(
        too_big.0,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{:?}",
        too_big.0
    );
    assert_eq!(bookings(&s, slot.id).await, 0);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_answer_that_is_a_server_error_is_not_kept_so_the_retry_runs_again() {
    // No person service is configured here, so creating a patient answers 503 whatever the body.
    let s = common::build_state(&common::database_url().unwrap()).await;
    let key = Uuid::new_v4().to_string();
    for _ in 0..2 {
        let r = post(&s, "/api/patients", "hub8-e", Some(&key), "{}").await;
        assert_eq!(r.0, StatusCode::SERVICE_UNAVAILABLE, "{r:?}");
        assert!(!r.1, "a server error is never replayed");
    }
    let kept =
        s.db.count(Stmt::text(
            "SELECT count(*) AS n FROM idempotency_keys WHERE caller = 'hub8-e'".to_string(),
        ))
        .await
        .unwrap();
    assert_eq!(kept, 0, "the claim was released, not kept");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_caller_header_that_cannot_be_read_is_refused_not_merged_into_the_anonymous_caller() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let schedule = common::new_schedule(&s.db).await;
    let slot = common::free_slot(&s.db, schedule.id, 404).await;
    let path = format!("/api/slots/{}/book", slot.id);
    let body = format!(r#"{{"person_id":"{}"}}"#, Uuid::new_v4());
    let resp = patient_administration_system::api::rest::router(s.clone())
        .oneshot(
            Request::post(&path)
                .header("content-type", "application/json")
                .header("idempotency-key", Uuid::new_v4().to_string())
                .header(
                    "x-user-id",
                    axum::http::HeaderValue::from_bytes(b"caf\xe9").unwrap(),
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(bookings(&s, slot.id).await, 0);
}

/// FND-96: a caller that stops waiting (a timeout, a closed page) does not stop the work half way, nor leave its key
/// "still running" for a day: the same request sent again gets the first one's answer.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_caller_who_stops_waiting_gets_the_answer_by_asking_again() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let schedule = common::new_schedule(&s.db).await;
    let slot = common::free_slot(&s.db, schedule.id, 405).await;
    let path = format!("/api/slots/{}/book", slot.id);
    let body = format!(r#"{{"person_id":"{}"}}"#, Uuid::new_v4());
    let key = Uuid::new_v4().to_string();

    // Someone else holds the slot's row, so the booking waits; meanwhile the caller gives up.
    let held = s.db.begin_txn().await.unwrap();
    held.run(Stmt::new(
        "SELECT id FROM slots WHERE id = $1 FOR UPDATE",
        [slot.id.into()],
    ))
    .await
    .unwrap();
    let gave_up = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        post(&s, &path, "hub8-gone", Some(&key), &body),
    )
    .await;
    assert!(gave_up.is_err(), "the booking waited: {gave_up:?}");
    held.commit().await.unwrap();

    let mut again = post(&s, &path, "hub8-gone", Some(&key), &body).await;
    for _ in 0..50 {
        if again.0 != StatusCode::CONFLICT {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        again = post(&s, &path, "hub8-gone", Some(&key), &body).await;
    }
    assert!(again.0.is_success(), "{again:?}");
    assert!(again.1, "the first one's answer");
    assert_eq!(bookings(&s, slot.id).await, 1);
}

/// A handler that dies must not leave its key "still running": the caller is told, and may send the request again.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_request_that_dies_gives_its_key_back() {
    use axum::{Router, middleware, routing::post as on_post};
    use patient_administration_system::api::rest::idempotency::idempotency_middleware;
    use std::sync::atomic::{AtomicBool, Ordering};
    static DIED: AtomicBool = AtomicBool::new(false);
    let s = common::build_state(&common::database_url().unwrap()).await;
    let app = Router::new()
        .route(
            "/dies-once",
            on_post(|| async {
                assert!(DIED.swap(true, Ordering::SeqCst), "the first one dies");
                "done"
            }),
        )
        .layer(middleware::from_fn_with_state(s, idempotency_middleware));
    let key = Uuid::new_v4().to_string();
    let send = async || {
        let req = Request::post("/dies-once")
            .header("x-user-id", "hub8-dies")
            .header("idempotency-key", &key)
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(req).await.unwrap().status()
    };
    assert_eq!(send().await, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(send().await, StatusCode::OK, "not 409, still running");
}
