//! FR-252: the audit log exported a day at a time, with a digest that shows a later change to any row in the
//! window. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn export(app: &axum::Router, from: &str, to: &str) -> (StatusCode, String, String) {
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/audit/export?from={from}&to={to}"))
                .header("x-user-id", "auditor-fr252")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = r.status();
    let kind = r
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let bytes = to_bytes(r.into_body(), 1 << 24).await.unwrap();
    (status, kind, String::from_utf8(bytes.to_vec()).unwrap())
}

/// The lines before the last, and the last parsed.
fn split(body: &str) -> (Vec<&str>, Value) {
    let mut lines: Vec<&str> = body.lines().collect();
    let last = lines.pop().expect("a trailer line");
    (lines, serde_json::from_str(last).unwrap())
}

fn digest(lines: &[&str]) -> String {
    let mut h = Sha256::new();
    for l in lines {
        h.update(l.as_bytes());
        h.update(b"\n");
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_days_export_has_a_digest_that_a_later_change_to_the_window_breaks() {
    let url = common::database_url().unwrap();
    let pool = PgPool::connect(&url).await.unwrap();
    let app = patient_administration_system::api::rest::router(common::build_state(&url).await);

    // An hour in 2001 that no other test writes to: the hour is drawn from this run's id.
    let hour = Uuid::new_v4().as_u128() % 8000;
    let (start,): (String,) = sqlx::query_as(
        "SELECT to_char(timestamptz '2001-01-01 00:00:00+00' + make_interval(hours => $1::int), \
         'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .bind(i32::try_from(hour).unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    let (end,): (String,) = sqlx::query_as(
        "SELECT to_char($1::timestamptz + interval '1 hour', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .bind(&start)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ids: Vec<Uuid> = (0..3).map(|_| Uuid::new_v4()).collect();
    for (i, id) in ids.iter().enumerate() {
        sqlx::query(
            "INSERT INTO audit_log (id, entity_type, entity_id, action, user_id, new_value, at) \
             VALUES ($1, 'appointment', $2, 'book', 'nurse-7', '{\"slot\": 1}', $3::timestamptz + make_interval(mins => $4::int))",
        )
        .bind(id)
        .bind(Uuid::new_v4())
        .bind(&start)
        .bind(i32::try_from(10 * (i + 1)).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    }

    let (status, kind, first) = export(&app, &start, &end).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(kind, "application/x-ndjson");
    let (lines, trailer) = split(&first);
    assert_eq!(lines.len(), 3, "{first}");
    // Oldest first, each a whole audit row.
    let got: Vec<Uuid> = lines
        .iter()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["id"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect();
    assert_eq!(got, ids);
    assert_eq!(trailer["export"], "audit_log");
    assert_eq!(trailer["rows"], 3);
    assert_eq!(trailer["sha256"], digest(&lines).as_str());

    // The same window again: the same bytes (the first export's own audit row is not in it).
    let (_, _, again) = export(&app, &start, &end).await;
    assert_eq!(again, first);

    // A row added to the window afterwards: the digest no longer matches the copy kept.
    sqlx::query(
        "INSERT INTO audit_log (id, entity_type, entity_id, action, user_id, at) \
         VALUES ($1, 'appointment', $2, 'cancel', 'intruder', $3::timestamptz + interval '50 minutes')",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(&start)
    .execute(&pool)
    .await
    .unwrap();
    let (_, _, added) = export(&app, &start, &end).await;
    let (_, after_add) = split(&added);
    assert_eq!(after_add["rows"], 4);
    assert_ne!(after_add["sha256"], trailer["sha256"]);

    // A row changed by someone who can switch off the append-only triggers (the table's owner, SEC-6): the
    // digest of the window changes too, though the number of rows does not.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE audit_log DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE audit_log SET user_id = 'somebody-else' WHERE id = $1")
        .bind(ids[1])
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE audit_log ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (_, _, changed) = export(&app, &start, &end).await;
    let (_, after_change) = split(&changed);
    assert_eq!(after_change["rows"], 4);
    assert_ne!(after_change["sha256"], after_add["sha256"]);

    // The exports were audited, with the window and the digest each one gave.
    let (logged,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM audit_log WHERE action = 'export_ndjson' AND user_id = 'auditor-fr252' \
         AND context->>'sha256' = $1",
    )
    .bind(trailer["sha256"].as_str().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(logged >= 2, "{logged}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_window_that_is_still_open_or_longer_than_a_day_is_refused() {
    let url = common::database_url().unwrap();
    let app = patient_administration_system::api::rest::router(common::build_state(&url).await);
    let now = jiff::Timestamp::now();
    let open_to = now.to_string();
    let open_from = (now - jiff::SignedDuration::from_hours(1)).to_string();
    let (status, _, body) = export(&app, &open_from, &open_to).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("five minutes"), "{body}");
    let (status, _, body) = export(&app, "2001-01-01T00:00:00Z", "2001-01-02T00:00:01Z").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("24 hours"), "{body}");
}

/// FND-69: an export reads a thousand rows at a time. Rows written in the same instant lie on both sides of the cut,
/// so none may be lost or given twice there.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_day_with_more_rows_than_one_read_is_exported_whole() {
    let url = common::database_url().unwrap();
    let pool = PgPool::connect(&url).await.unwrap();
    let app = patient_administration_system::api::rest::router(common::build_state(&url).await);
    // An hour in 1990 of this run's own.
    let hour = i32::try_from(Uuid::new_v4().as_u128() % 8000).unwrap();
    let (start, end): (String, String) = sqlx::query_as(
        "SELECT to_char(t, 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), to_char(t + interval '1 hour', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') \
         FROM (SELECT timestamptz '1990-01-01 00:00:00+00' + make_interval(hours => $1::int) AS t) w",
    )
    .bind(hour)
    .fetch_one(&pool)
    .await
    .unwrap();
    // 2 300 rows, 700 to an instant.
    sqlx::query(
        "INSERT INTO audit_log (id, entity_type, entity_id, action, at) \
         SELECT gen_random_uuid(), 'appointment', gen_random_uuid(), 'book', $1::timestamptz + make_interval(mins => n / 700) \
         FROM generate_series(0, 2299) n",
    )
    .bind(&start)
    .execute(&pool)
    .await
    .unwrap();
    let (stored,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM audit_log WHERE at >= $1::timestamptz AND at < $2::timestamptz",
    )
    .bind(&start)
    .bind(&end)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (status, _, body) = export(&app, &start, &end).await;
    assert_eq!(status, StatusCode::OK);
    let (lines, trailer) = split(&body);
    let ids: std::collections::BTreeSet<&str> = lines.iter().copied().collect();
    assert_eq!(lines.len() as i64, stored);
    assert_eq!(ids.len(), lines.len(), "a row is in the export twice");
    assert_eq!(trailer["rows"], stored);
    assert_eq!(trailer["sha256"], digest(&lines).as_str());
}
