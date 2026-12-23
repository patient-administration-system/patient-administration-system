//! NEW-15: follow-up target dates and the delayed-follow-up report. Needs PostgreSQL: `cargo test -- --ignored`.
//!
//! The report hides cells under k and other runs may have left entries behind, so this works in
//! differences: it adds ten unbooked entries 100% past their target and ten booked ones on time, and checks
//! the published total rose by twenty and both cells are counted apart. The exact percentages are unit
//! tests in `follow_up_delay`.

use crate::common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use jiff::Timestamp;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::follow_up_delay::{DelayReport, FollowUpDelayService};
use tower::ServiceExt;
use uuid::Uuid;

fn cell(r: &DelayReport, booked: bool, band: &str) -> Option<i64> {
    r.cells
        .iter()
        .find(|c| {
            c.dims.contains(&("booked".to_string(), booked.to_string()))
                && c.dims.contains(&("band".to_string(), band.to_string()))
        })
        .and_then(|c| c.count)
}

/// The open entries with a target. Counted here and not read from the report, which withholds a total under 10.
async fn with_a_target(db: &patient_administration_system::db::sql::Pool) -> i64 {
    db.one(Stmt::text(
        "SELECT count(*)::bigint AS n FROM waitlist_entries \
         WHERE follow_up_target IS NOT NULL AND status IN ('waiting','booked')",
    ))
    .await
    .unwrap()
    .unwrap()
    .col("n")
    .unwrap()
}

/// A waiting-list entry added `days_ago` days ago, waiting or booked.
async fn entry(
    db: &patient_administration_system::db::sql::Pool,
    days_ago: i64,
    booked: bool,
) -> Uuid {
    let id = Uuid::new_v4();
    db.run(Stmt::new("INSERT INTO waitlist_entries (id, person_id, target_service, priority, status, created_at, updated_at) \
         VALUES ($1, $2, 'new15', 'routine', $3, now() - make_interval(days => $4), now())",
        [
            id.into(),
            Uuid::new_v4().into(),
            (if booked { "booked" } else { "waiting" }).into(),
            (days_ago as i32).into(),
        ],
    ))
    .await
    .unwrap();
    id
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn overdue_and_on_time_follow_ups_are_counted_apart_booked_and_not() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let svc = FollowUpDelayService::new(state.db.clone());
    let tz = patient_administration_system::inbound::messages::timezone().unwrap();
    let today = Timestamp::now().to_zoned_datetime(tz.clone()).date();
    let before = with_a_target(&state.db).await;

    // Ten in every cell, waiting and booked: added so many days ago, with a target so many days from today. A cell with
    // fewer, left by another test, would have one of these withheld beside it.
    for (days_ago, target) in [(56, -28), (56, -21), (56, -14), (0, 28)] {
        for booked in [false, true] {
            for _ in 0..10 {
                let id = entry(&state.db, days_ago, booked).await;
                svc.set_target(
                    id,
                    today + patient_administration_system::time::days(target),
                    "Clinic coordinator",
                    &UserContext::system(),
                )
                .await
                .unwrap();
            }
        }
    }

    let after = svc.report(today, 10).await.unwrap();
    // Another test may add one meanwhile.
    let (total, now) = (after.total.unwrap(), with_a_target(&state.db).await);
    assert!(
        before + 80 <= total && total <= now,
        "every entry with a target is counted once: {before} + 80, {total}, {now}"
    );
    for band in ["on_time", "under_50", "50_to_99", "100_or_more"] {
        for booked in [false, true] {
            assert!(
                cell(&after, booked, band).is_some_and(|n| n >= 10),
                "{band} {booked}: {:?}",
                after.cells
            );
        }
    }
    // No identifier in the report.
    let text = serde_json::to_string(&after).unwrap();
    assert!(
        !text.contains("person_id") && !text.contains("\"id\""),
        "{text}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn setting_a_target_needs_a_named_person_and_is_audited() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let id = entry(&state.db, 3, false).await;
    let app = patient_administration_system::api::rest::router(state.clone());
    let put = |body: serde_json::Value| {
        Request::builder()
            .method("PUT")
            .uri(format!("/api/waitlist/{id}/follow-up-target"))
            .header("if-match", "*")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let target = (Timestamp::now() + patient_administration_system::time::days(30))
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();

    let refused = app
        .clone()
        .oneshot(put(
            serde_json::json!({ "target_date": target, "set_by": "  " }),
        ))
        .await
        .unwrap();
    assert!(refused.status().is_client_error(), "{}", refused.status());
    let row = state
        .db
        .one(Stmt::new(
            "SELECT follow_up_target IS NULL AS unset FROM waitlist_entries WHERE id = $1",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert!(
        row.col::<bool>("unset").unwrap(),
        "a refused request changes nothing"
    );

    let ok = app
        .oneshot(put(
            serde_json::json!({ "target_date": target, "set_by": "Clinic coordinator" }),
        ))
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let audit = state
        .db
        .one(Stmt::new("SELECT count(*) AS n FROM audit_log WHERE entity_id = $1 AND action = 'set_follow_up_target'",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(audit.col::<i64>("n").unwrap(), 1);

    // A removed or treated entry has no follow-up to date.
    state
        .db
        .run(Stmt::new(
            "UPDATE waitlist_entries SET status = 'treated' WHERE id = $1",
            [id.into()],
        ))
        .await
        .unwrap();
    let svc = FollowUpDelayService::new(state.db.clone());
    assert!(
        svc.set_target(id, target, "Clinic coordinator", &UserContext::system())
            .await
            .is_err()
    );
}

/// OFH-11: the follow-up target needs the entry's version. None is 428, an old one is 412 and changes nothing,
/// the one just read is 200.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn setting_a_target_needs_the_entrys_version() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let id = entry(&state.db, 3, false).await;
    let app = patient_administration_system::api::rest::router(state.clone());
    let target = (Timestamp::now() + patient_administration_system::time::days(30))
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    let body =
        serde_json::json!({ "target_date": target, "set_by": "Clinic coordinator" }).to_string();
    let put = |if_match: Option<&str>| {
        let mut b = Request::builder()
            .method("PUT")
            .uri(format!("/api/waitlist/{id}/follow-up-target"))
            .header("content-type", "application/json");
        if let Some(t) = if_match {
            b = b.header("if-match", t);
        }
        b.body(Body::from(body.clone())).unwrap()
    };
    let unset = || async {
        state
            .db
            .one(Stmt::new(
                "SELECT follow_up_target IS NULL AS unset FROM waitlist_entries WHERE id = $1",
                [id.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .col::<bool>("unset")
            .unwrap()
    };

    let read = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/waitlist/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let tag = read
        .headers()
        .get("etag")
        .expect("a read carries the version")
        .to_str()
        .unwrap()
        .to_string();

    let none = app.clone().oneshot(put(None)).await.unwrap();
    assert_eq!(none.status(), 428);
    let old = app
        .clone()
        .oneshot(put(Some("\"2000-01-01T00:00:00.000000Z\"")))
        .await
        .unwrap();
    assert_eq!(old.status(), 412);
    assert!(unset().await, "a refused request changes nothing");

    let ok = app.clone().oneshot(put(Some(&tag))).await.unwrap();
    assert_eq!(ok.status(), 200);
    assert!(!unset().await);
    let again = app.oneshot(put(Some(&tag))).await.unwrap();
    assert_eq!(again.status(), 412, "the version moved");
}
