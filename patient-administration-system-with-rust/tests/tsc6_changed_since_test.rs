//! TSC-6: the main lists say what changed in a window, for an integrator that polls rather than subscribes.
//! Each list gets rows whose `updated_at` is set inside a window in 2001, which no other test's rows reach, and
//! one just before it; the window is read a row a page, so the walk crosses pages. Needs PostgreSQL:
//! `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::db::sql::{Conn, Stmt};
use tower::ServiceExt;
use uuid::Uuid;

/// A day of its own for each run, in the past where no other test's rows are, so a long-used database does not
/// add the rows of an earlier run to this one's window.
fn window() -> (String, String) {
    let day = Uuid::new_v4().as_u128() % 10_000;
    let since = jiff::Timestamp::from_second(978_307_200).unwrap()
        + jiff::SignedDuration::from_hours(i64::try_from(day).unwrap() * 24);
    let before = since + jiff::SignedDuration::from_hours(24);
    (since.to_string(), before.to_string())
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, serde_json::Value) {
    let r = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = r.status();
    let body = to_bytes(r.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

/// Every id on every page from `first`, following `meta.next`.
async fn walk(app: &axum::Router, first: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut uri = Some(first.to_string());
    let mut pages = 0;
    while let Some(u) = uri.take() {
        let (status, body) = get(app, &u).await;
        assert_eq!(status, StatusCode::OK, "{u}: {body}");
        for row in body["data"].as_array().unwrap() {
            ids.push(row["id"].as_str().unwrap().to_string());
        }
        uri = body["meta"]["next"].as_str().map(str::to_string);
        pages += 1;
        assert!(pages < 100, "the pages end");
    }
    ids
}

/// Set a row's `updated_at` to an offset in seconds from `since`, the start of the window (negative is before it).
async fn changed_at(
    db: &patient_administration_system::db::sql::Pool,
    table: &str,
    since: &str,
    id: Uuid,
    offset_secs: i64,
) {
    db.run(Stmt::new(
        format!("UPDATE {table} SET updated_at = $2::timestamptz + make_interval(secs => $3) WHERE id = $1"),
        [id.into(), since.into(), offset_secs.into()],
    ))
    .await
    .unwrap();
}

/// Rows of `table` before, inside (twice, the later one first in creation order) and after the window, and
/// what a walk of the window must find: the two inside, oldest change first.
async fn spread(
    db: &patient_administration_system::db::sql::Pool,
    table: &str,
    since: &str,
    ids: [Uuid; 4],
) -> Vec<String> {
    let [before, late, early, after] = ids;
    changed_at(db, table, since, before, -1).await;
    changed_at(db, table, since, late, 7_200).await;
    changed_at(db, table, since, early, 3_600).await;
    changed_at(db, table, since, after, 86_400).await;
    vec![early.to_string(), late.to_string()]
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn each_list_returns_only_what_changed_in_the_window_oldest_change_first_across_pages() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let app = patient_administration_system::api::rest::router(s.clone());
    let (since, before) = window();
    let window = format!("updated_since={since}&updated_before={before}&limit=1");

    // Appointments.
    let mut appts = [Uuid::nil(); 4];
    for id in &mut appts {
        *id = Uuid::new_v4();
        s.db.run(Stmt::new(
            "INSERT INTO appointments (id, person_id, start_datetime, end_datetime, status, created_at, updated_at) \
             VALUES ($1, $2, now(), now() + interval '30 minutes', 'booked', now(), now())",
            [(*id).into(), Uuid::new_v4().into()],
        ))
        .await
        .unwrap();
    }
    let expected = spread(&s.db, "appointments", &since, appts).await;
    assert_eq!(
        walk(&app, &format!("/api/appointments?{window}")).await,
        expected
    );

    // Referrals.
    let service = format!("svc-{}", Uuid::new_v4());
    let mut refs = [Uuid::nil(); 4];
    for id in &mut refs {
        let (r, _) = s
            .referrals
            .create(
                patient_administration_system::referrals::NewReferral {
                    person_id: Uuid::new_v4(),
                    source: "internal".into(),
                    external_ref: None,
                    target_service: service.clone(),
                    reason: None,
                    referring_worker_id: None,
                    received_at: None,
                },
                &patient_administration_system::db::repositories::audit::UserContext::system(),
            )
            .await
            .unwrap();
        *id = r.id;
    }
    let expected = spread(&s.db, "referrals", &since, refs).await;
    assert_eq!(
        walk(&app, &format!("/api/referrals?{window}")).await,
        expected
    );
    assert_eq!(
        walk(&app, &format!("/api/referrals?service={service}&{window}")).await,
        expected,
        "with a filter"
    );

    // Waiting-list entries, of every service.
    let mut entries = [Uuid::nil(); 4];
    for id in &mut entries {
        *id = Uuid::new_v4();
        s.db.run(Stmt::new(
            "INSERT INTO waitlist_entries (id, person_id, target_service, priority, status, created_at, updated_at) \
             VALUES ($1, $2, $3, 'routine', 'waiting', now(), now())",
            [(*id).into(), Uuid::new_v4().into(), service.clone().into()],
        ))
        .await
        .unwrap();
    }
    let expected = spread(&s.db, "waitlist_entries", &since, entries).await;
    assert_eq!(
        walk(&app, &format!("/api/waitlist?{window}")).await,
        expected
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_window_that_cannot_be_walked_is_refused_and_the_old_lists_are_unchanged() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let app = patient_administration_system::api::rest::router(s);
    let (since, before) = window();
    for uri in [
        format!("/api/appointments?updated_before={before}"),
        format!("/api/referrals?updated_since={before}&updated_before={since}"),
        "/api/appointments".to_string(),
        "/api/waitlist".to_string(),
        format!("/api/appointments?from={since}"),
    ] {
        let (status, body) = get(&app, &uri).await;
        assert!(status.is_client_error(), "{uri}: {status} {body}");
    }
    // The next page starts after a row, so its link names that row and when it changed. The row alone is refused,
    // and so is the cursor of another kind of list.
    let after = Uuid::new_v4();
    for uri in [
        format!("/api/referrals?after={after}&limit=1"),
        format!("/api/waitlist?service=x&after={after}"),
    ] {
        let (status, body) = get(&app, &uri).await;
        assert!(status.is_client_error(), "{uri}: {status} {body}");
    }
    let (_, first) = get(&app, "/api/referrals?limit=1").await;
    if let Some(next) = first["meta"]["next"].as_str() {
        let mixed = format!("{next}&updated_since={since}");
        let (status, _) = get(&app, &mixed).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{mixed}");
    }
    let (status, _) = get(&app, &format!("/api/appointments?from={since}&to={before}")).await;
    assert_eq!(status, StatusCode::OK, "a window of starts still works");
    let (status, _) = get(&app, "/api/waitlist?service=cardiology").await;
    assert_eq!(status, StatusCode::OK, "a service's list still works");
}

/// FND-24: a row of the first page changes again before the second page is read, so it leaves its place in the order.
/// Every other row is still returned, on both surfaces, because the next page starts after the last row given and not
/// at a count of rows.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_row_changed_between_two_pages_hides_no_other_row() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let app = patient_administration_system::api::rest::router(s.clone()).merge(
        patient_administration_system::api::fhir::fhir_router(s.clone()),
    );
    for fhir in [false, true] {
        let (since, before) = window();
        let mut ids = Vec::new();
        for n in 0..5_i64 {
            let id = Uuid::new_v4();
            s.db.run(Stmt::new(
                "INSERT INTO appointments (id, person_id, start_datetime, end_datetime, status, created_at, updated_at) \
                 VALUES ($1, $2, now(), now() + interval '30 minutes', 'booked', now(), now())",
                [id.into(), Uuid::new_v4().into()],
            ))
            .await
            .unwrap();
            // Two share a moment, across the edge of the first page.
            changed_at(
                &s.db,
                "appointments",
                &since,
                id,
                [60, 120, 120, 180, 240][n as usize],
            )
            .await;
            ids.push(id);
        }
        let first = if fhir {
            format!("/fhir/Appointment?_lastUpdated=ge{since}&_lastUpdated=lt{before}&_count=2")
        } else {
            format!("/api/appointments?updated_since={since}&updated_before={before}&limit=2")
        };
        let read = async |uri: &str| {
            let (status, b) = get(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {b}");
            let (rows, next) = if fhir {
                let links = b["link"].as_array().unwrap();
                let next = links.iter().find(|l| l["relation"] == "next");
                (
                    b["entry"].as_array().cloned().unwrap_or_default(),
                    next.map(|l| l["url"].as_str().unwrap().to_string()),
                )
            } else {
                (
                    b["data"].as_array().unwrap().clone(),
                    b["meta"]["next"].as_str().map(String::from),
                )
            };
            let id = |r: &serde_json::Value| {
                let r = if fhir { &r["resource"] } else { r };
                r["id"].as_str().unwrap().parse::<Uuid>().unwrap()
            };
            (rows.iter().map(id).collect::<Vec<_>>(), next)
        };
        let (mut seen, mut next) = read(&first).await;
        assert_eq!(seen.len(), 2);
        // Changed again, today: it is out of this window, and the next poll will have it.
        s.db.run(Stmt::new(
            "UPDATE appointments SET updated_at = now() WHERE id = $1",
            [seen[0].into()],
        ))
        .await
        .unwrap();
        while let Some(uri) = next.take() {
            let (more, after) = read(&uri).await;
            seen.extend(more);
            next = after;
        }
        seen.sort();
        ids.sort();
        assert_eq!(seen, ids, "each row once (fhir: {fhir})");
    }
}
