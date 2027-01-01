//! The measurement feed: the postcode lookup a health board loads, and the job that fills
//! `person_demographics` from it. Needs PostgreSQL: `cargo test -- --ignored --test-threads=1`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::Timestamp;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt, Transact};
use patient_administration_system::upstream::{Person, StubPersonClient};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

fn person(id: Uuid, born: Option<&str>, postcode: Option<&str>) -> Person {
    let mut data = serde_json::Map::new();
    if let Some(b) = born {
        data.insert("birth_date".into(), b.into());
    }
    if let Some(p) = postcode {
        data.insert(
            "addresses".into(),
            serde_json::json!([{ "line": ["1 Test Street"], "postal_code": p }]),
        );
    }
    Person { id, data }
}

async fn with_appointment(s: &patient_administration_system::api::rest::AppState, p: Uuid) {
    let schedule = common::new_schedule(&s.db).await.id;
    let slot = common::free_slot(&s.db, schedule, 9).await;
    s.scheduling.book_slot(slot.id, p, &sys()).await.unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn the_lookup_loads_good_lines_counts_bad_ones_and_needs_a_named_dataset() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let tag = Uuid::new_v4().as_u128() % 90 + 10;
    let csv = format!(
        "postcode,quintile\nzz{tag} 1ab,2\nZZ{tag}2AB, 5\nbad,1\nZZ{tag}3AB,9\nZZ{tag}4AB,1,extra\n"
    );
    // Refused by the check itself, naming what is missing, not by something later failing.
    let e = s
        .analytics
        .load_deprivation_lookup(&csv, " ", "A", &sys())
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("name the dataset"),
        "blank dataset: {e}"
    );
    // Refused by the check itself, naming what is missing, not by something later failing.
    let e = s
        .analytics
        .load_deprivation_lookup(&csv, "WIMD test", " ", &sys())
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("name the dataset"),
        "blank loader: {e}"
    );
    let (loaded, rejected) = s
        .analytics
        .load_deprivation_lookup(&csv, "WIMD test", "Analyst A", &sys())
        .await
        .unwrap();
    assert_eq!(
        (loaded, rejected),
        (2, 3),
        "the header is not a rejection; three lines are"
    );
    let row =
        s.db.one(Stmt::text(format!(
            "SELECT quintile FROM deprivation_lookup WHERE postcode = 'ZZ{tag}1AB'"
        )))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.col::<i16>("quintile").unwrap(),
        2,
        "stored upper-case with no space"
    );
    // Loading again replaces rather than duplicates.
    let again = format!("ZZ{tag}1AB,4\n");
    s.analytics
        .load_deprivation_lookup(&again, "WIMD test 2", "Analyst A", &sys())
        .await
        .unwrap();
    let row =
        s.db.one(Stmt::text(format!(
            "SELECT quintile, dataset FROM deprivation_lookup WHERE postcode = 'ZZ{tag}1AB'"
        )))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.col::<i16>("quintile").unwrap(), 4);
    assert_eq!(row.col::<String>("dataset").unwrap(), "WIMD test 2");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn the_job_fills_age_band_and_quintile_keeps_only_the_bands_and_does_it_once() {
    let stub = Arc::new(StubPersonClient::new());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let tag = Uuid::new_v4().as_u128() % 90 + 10;
    s.analytics
        .load_deprivation_lookup(&format!("ZZ{tag}1AB,2\n"), "WIMD test", "Analyst A", &sys())
        .await
        .unwrap();

    let year = patient_administration_system::time::utc_date(Timestamp::now()).year();
    let (both, age_only, none, unknown_pc) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    stub.insert(person(
        both,
        Some(&format!("{}-01-01", year - 30)),
        Some(&format!("zz{tag} 1ab")),
    ));
    stub.insert(person(
        age_only,
        Some(&format!("{}-01-01", year - 80)),
        None,
    ));
    stub.insert(person(none, None, None));
    stub.insert(person(
        unknown_pc,
        Some(&format!("{}-01-01", year - 20)),
        // Unique to this run: the lookup is shared, and another test leaves its own rows in it.
        Some(&format!("zy{tag} 9zz")),
    ));
    // Out of ten bands, not the five in use, and person-service does not know them now: asked for once, then left for two
    // days like any other failure (FND-234).
    let rescaled = Uuid::new_v4();
    let sql = "INSERT INTO person_demographics (person_id, deprivation_quintile, deprivation_scale, source) VALUES ($1, 7, 10, 'ETL')";
    s.db.run(Stmt::new(sql, [rescaled.into()])).await.unwrap();
    for p in [both, age_only, none, unknown_pc, rescaled] {
        with_appointment(&s, p).await;
    }
    let upstream = patient_administration_system::upstream::UserContext::default();
    let n = s
        .analytics
        .refresh_demographics(
            s.person_client.as_ref().unwrap().as_ref(),
            5000,
            &upstream,
            &sys(),
        )
        .await
        .unwrap();
    assert!(n.0 >= 4, "{n:?}");

    let get = |p: Uuid| {
        let db = s.db.clone();
        async move {
            db.one(Stmt::new("SELECT age_band, deprivation_quintile, source FROM person_demographics WHERE person_id = $1",
                [p.into()],
            ))
            .await
            .unwrap()
            .map(|r| {
                (
                    r.col::<Option<String>>("age_band").unwrap(),
                    r.col::<Option<i16>>("deprivation_quintile").unwrap(),
                    r.col::<String>("source").unwrap(),
                )
            })
        }
    };
    let b = get(both).await.unwrap();
    assert_eq!((b.0.as_deref(), b.1), (Some("25-34"), Some(2)));
    assert!(b.2.contains("WIMD test"), "{}", b.2);
    assert_eq!(get(age_only).await.unwrap().0.as_deref(), Some("75+"));
    assert_eq!(
        get(age_only).await.unwrap().1,
        None,
        "no postcode, no quintile"
    );
    assert_eq!(
        get(unknown_pc).await.unwrap().1,
        None,
        "a postcode not in the lookup is unknown, not guessed"
    );
    assert_eq!(
        get(none).await,
        Some((None, None, "refresh:unknown".into()))
    );

    // Done once: a second run does not touch them again.
    let before = get(both).await;
    let repeat = s
        .analytics
        .refresh_demographics(
            s.person_client.as_ref().unwrap().as_ref(),
            5000,
            &upstream,
            &sys(),
        )
        .await
        .unwrap();
    assert_eq!(get(both).await, before);
    assert_eq!(
        repeat,
        (0, 0),
        "neither unknowns nor failures are retried immediately"
    );
    let known = Uuid::new_v4();
    let unknown = Uuid::new_v4();
    let missing = Uuid::new_v4();
    stub.insert(person(known, Some("1990-01-01"), None));
    stub.insert(person(unknown, None, None));
    for id in [known, unknown, missing] {
        with_appointment(&s, id).await;
    }
    for counts in [(0, 1), (1, 0), (1, 0), (0, 0)] {
        assert_eq!(
            s.analytics
                .refresh_demographics(stub.as_ref(), 1, &upstream, &sys())
                .await
                .unwrap(),
            counts
        );
    }
    assert!(get(known).await.unwrap().0.is_some());
    assert_eq!(get(missing).await.unwrap().2, "refresh:unavailable");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn the_http_endpoints_load_and_refresh() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let app = patient_administration_system::api::rest::router(s);
    let tag = Uuid::new_v4().as_u128() % 90 + 10;
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/analytics/deprivation-lookup?dataset=Local%20test&loaded_by=Analyst%20A")
                .header("content-type", "text/csv")
                .body(Body::from(format!(
                    "postcode,quintile\n0{tag}-١,3\nnonsense\n"
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v: serde_json::Value =
        serde_json::from_slice(&to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(
        (v["data"]["loaded"].as_u64(), v["data"]["rejected"].as_u64()),
        (Some(1), Some(1))
    );
    // No person-service configured: said plainly, not a crash.
    let r = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/analytics/demographics/refresh")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        r.status().is_server_error() || r.status() == StatusCode::BAD_GATEWAY,
        "{}",
        r.status()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn a_caller_has_a_daily_query_budget_so_differencing_across_queries_is_bounded_and_visible() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    // SAFETY: single-threaded (see the header).
    unsafe { std::env::set_var("PAS_ANALYTICS_QUERY_BUDGET", "3") };
    let me = |name: &str| UserContext {
        user_id: Some(format!("{name}-{}", Uuid::new_v4())),
        ..UserContext::system()
    };
    let (alice, bob) = (me("alice"), me("bob"));
    for i in 0..3 {
        s.analytics
            .charge_query(
                "appointment-outcomes",
                serde_json::json!({ "i": i }),
                &alice,
            )
            .await
            .unwrap();
    }
    let e = s
        .analytics
        .charge_query("appointment-outcomes", serde_json::json!({}), &alice)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("budget"), "{e}");
    // Another caller has their own budget, and the first caller's queries are on the record with their shape.
    s.analytics
        .charge_query("refill-rates", serde_json::json!({}), &bob)
        .await
        .unwrap();
    let row = s
        .db
        .one(Stmt::new("SELECT count(*)::bigint AS n FROM audit_log WHERE action = 'analytics_query' AND user_id = $1",
            [alice.user_id.clone().into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.col::<i64>("n").unwrap(), 3);
    unsafe { std::env::remove_var("PAS_ANALYTICS_QUERY_BUDGET") };
}

/// PA-06: two queries at the last unit of a caller's budget, at the same moment: exactly one is answered and one
/// charge is recorded.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn two_queries_at_the_last_unit_of_the_budget_are_not_both_answered() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let budget =
        patient_administration_system::analytics::AnalyticsService::query_budget().unwrap();
    let caller = UserContext {
        user_id: Some(format!("racer-{}", Uuid::new_v4())),
        ..UserContext::system()
    };
    for i in 0..budget - 1 {
        s.analytics
            .charge_query("refill-rates", serde_json::json!({ "i": i }), &caller)
            .await
            .unwrap();
    }
    // Make the two queries overlap every time: another transaction holds a lock that lets each count the
    // caller's charges but stops its insert, so both have counted before either has charged. Without a lock of
    // the charge's own both would then be answered.
    let blocker = s.db.begin_txn().await.unwrap();
    blocker
        .run(Stmt::text(
            "LOCK TABLE audit_log IN SHARE ROW EXCLUSIVE MODE",
        ))
        .await
        .unwrap();
    let charge = |last: &'static str| {
        let (s, caller) = (s.clone(), caller.clone());
        tokio::spawn(async move {
            s.analytics
                .charge_query("refill-rates", serde_json::json!({ "last": last }), &caller)
                .await
        })
    };
    let (a, b) = (charge("a"), charge("b"));
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    blocker.rollback().await.unwrap();
    let (a, b) = (a.await.unwrap(), b.await.unwrap());
    assert!(
        a.is_ok() != b.is_ok(),
        "exactly one is answered: {a:?} {b:?}"
    );
    let charged: i64 = s
        .db
        .one(Stmt::new(
            "SELECT count(*)::bigint AS n FROM audit_log WHERE action = 'analytics_query' AND user_id = $1",
            [caller.user_id.clone().into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("n")
        .unwrap();
    assert_eq!(charged, budget, "one charge for the last unit");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL)"]
async fn the_lookup_counts_duplicate_and_conflicting_postcodes_without_guessing() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let tag = Uuid::new_v4().as_u128() % 90 + 10;
    let prior = format!("XY{tag}1AB");
    let load = async |csv: &str, dataset: &str| {
        s.analytics
            .load_deprivation_lookup(csv, dataset, "Analyst", &sys())
            .await
            .unwrap()
    };
    assert_eq!(load(&format!("{prior},4"), "prior").await, (1, 0));
    let input = format!(
        "\n Postcode , QUINTILE \n{prior},1\nxy{tag} 1ab,2\n{prior},1\nXY{tag}2AB,5\nxy{tag} 2ab,5\n"
    );
    assert_eq!(load(&input, "replacement").await, (1, 4));
    let row =
        s.db.one(Stmt::new(
            "SELECT quintile, dataset FROM deprivation_lookup WHERE postcode = $1",
            [prior.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.col::<i16>("quintile").unwrap(), 4);
    assert_eq!(row.col::<String>("dataset").unwrap(), "prior");
    assert_eq!(
        load("not a postcode,3\npostcode,quintile\n", "invalid").await,
        (0, 2)
    );
}

/// QUAL-40: leading zeros and hyphens are part of the board's exact lookup key.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL)"]
async fn local_postal_codes_keep_significant_characters_and_reject_conflicts() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let records = "postcode,quintile\n0123,1\n123,2\n123-4567,3\n1234567,4\n\
                   ١٢٣٤,5\nk1a 0b1,2\nK1A0B1,2\n001-33,1\n001-33,4\n\
                   1--23,3\n123-,5\n123.4,1\nbad,1\n";
    let loaded = s
        .analytics
        .load_deprivation_lookup(records, "local index", "Analyst", &sys())
        .await
        .unwrap();
    assert_eq!(loaded, (6, 7));
    for (key, expected) in [
        ("0123", 1),
        ("123", 2),
        ("123-4567", 3),
        ("1234567", 4),
        ("١٢٣٤", 5),
        ("K1A0B1", 2),
    ] {
        let row =
            s.db.one(Stmt::new(
                "SELECT quintile FROM deprivation_lookup WHERE postcode = $1",
                [key.to_owned().into()],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.col::<i16>("quintile").unwrap(), expected, "{key}");
    }
}

/// FR-146: a street helps deliver a letter, but must not select a workplace for a patient's area.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL)"]
async fn the_equity_feed_uses_one_current_home_area_or_leaves_it_unknown() {
    use serde_json::json;
    let stub = Arc::new(StubPersonClient::new());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let tag = Uuid::new_v4().as_u128() % 90 + 10;
    let other = format!("XZ{tag}2CD");
    let home = format!("XZ{tag}1AB");
    s.analytics
        .load_deprivation_lookup(
            &format!("{other},5\n{home},1\n012-3456,3\n"),
            "local index",
            "Analyst",
            &sys(),
        )
        .await
        .unwrap();
    let work = json!({"use":"work","line":["Main Street"],"postalCode":other});
    let residence = json!({"use_type":"HOME","postal_code":home});
    let mut cases = Vec::new();
    for (addresses, expected) in [
        (json!([work, residence]), Some(1)),
        (json!([{"postalCode":other}, residence]), Some(1)),
        (json!([work, {"use_type":"billing","zip":home}]), None),
        (json!([residence, {"use":"home","zip":other}]), None),
        (json!([{"use":"home","zip":"ZZ-00"}, residence]), None),
        (
            json!([{"use":"home","period":{"end":"2000"},"zip":other}, {"zip":"012-3456"}]),
            Some(3),
        ),
        (json!({"postalCode":"012-3456"}), Some(3)),
    ] {
        let id = Uuid::new_v4();
        let mut record = person(id, Some("1980-01-01"), None);
        record.data.insert("addresses".into(), addresses);
        stub.insert(record);
        with_appointment(&s, id).await;
        cases.push((id, expected));
    }
    let upstream = patient_administration_system::upstream::UserContext::default();
    s.analytics
        .refresh_demographics(stub.as_ref(), 5000, &upstream, &sys())
        .await
        .unwrap();
    for (id, expected) in cases {
        let r =
            s.db.one(Stmt::new(
                "SELECT age_band, deprivation_quintile, source FROM person_demographics WHERE person_id = $1",
                [id.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        assert!(r.col::<Option<String>>("age_band").unwrap().is_some());
        assert_eq!(
            r.col::<Option<i16>>("deprivation_quintile").unwrap(),
            expected
        );
        assert_eq!(
            r.col::<String>("source").unwrap(),
            if expected.is_some() {
                "refresh:local index"
            } else {
                "refresh:age-only"
            }
        );
    }
}

/// QUAL-40 finding 9 (FR-145, FR-146): overlapping postal codes from different countries stay separate.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL)"]
async fn country_scoped_lookup_separates_overlapping_postal_systems() {
    use serde_json::json;
    let stub = Arc::new(StubPersonClient::new());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let code = format!("{}", 1000 + (Uuid::new_v4().as_u128() % 8000));
    let csv = format!("country,postcode,quintile\nBE,{code},2\nCH,{code},5\n");
    let loaded = s
        .analytics
        .load_deprivation_lookup(&csv, "cross-border", "Analyst", &sys())
        .await
        .unwrap();
    assert_eq!(loaded, (2, 0));

    let mut cases = Vec::new();
    for (addresses, expected) in [
        (
            json!([{"use":"home","postal_code":code,"country":"be"}]),
            Some(2),
        ),
        (
            json!([{"use":"home","postal_code":code,"country":"CH"}]),
            Some(5),
        ),
        (json!([{"use":"home","postal_code":code}]), None),
        (
            json!([
                {"use":"home","postal_code":code,"country":"BE"},
                {"use":"home","postal_code":code,"country":"CH"}
            ]),
            None,
        ),
    ] {
        let id = Uuid::new_v4();
        let mut record = person(id, Some("1985-05-05"), None);
        record.data.insert("addresses".into(), addresses);
        stub.insert(record);
        with_appointment(&s, id).await;
        cases.push((id, expected));
    }
    let upstream = patient_administration_system::upstream::UserContext::default();
    s.analytics
        .refresh_demographics(stub.as_ref(), 5000, &upstream, &sys())
        .await
        .unwrap();
    for (id, expected) in cases {
        let r =
            s.db.one(Stmt::new(
                "SELECT deprivation_quintile FROM person_demographics WHERE person_id = $1",
                [id.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            r.col::<Option<i16>>("deprivation_quintile").unwrap(),
            expected
        );
    }
}

/// QUAL-40 finding 9 (FR-145, FR-146): `PAS_DEPRIVATION_BANDS` supports deciles (1 to 10) and `band` headers.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn configurable_deprivation_band_count_supports_deciles_end_to_end() {
    use serde_json::json;
    let prev = std::env::var("PAS_DEPRIVATION_BANDS").ok();
    // SAFETY: DB tests run with `--test-threads=1`, and the variable is restored before returning.
    unsafe { std::env::set_var("PAS_DEPRIVATION_BANDS", "10") };
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: single-threaded DB test cleanup.
            unsafe {
                match &self.0 {
                    Some(v) => std::env::set_var("PAS_DEPRIVATION_BANDS", v),
                    None => std::env::remove_var("PAS_DEPRIVATION_BANDS"),
                }
            }
        }
    }
    let _restore = Restore(prev);

    let stub = Arc::new(StubPersonClient::new());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let code_ok = format!("{}", 6000 + (Uuid::new_v4().as_u128() % 3000));
    let code_oob = format!("{}", 9000 + (Uuid::new_v4().as_u128() % 900));
    let csv = format!("country,postcode,band\nNZ,{code_ok},10\nNZ,{code_oob},11\n");
    let loaded = s
        .analytics
        .load_deprivation_lookup(&csv, "NZDep deciles", "Analyst", &sys())
        .await
        .unwrap();
    assert_eq!(loaded, (1, 1));

    let id = Uuid::new_v4();
    let mut record = person(id, Some("1985-05-05"), None);
    record.data.insert(
        "addresses".into(),
        json!([{"use":"home","postal_code":code_ok,"country":"NZ"}]),
    );
    stub.insert(record);
    with_appointment(&s, id).await;

    let upstream = patient_administration_system::upstream::UserContext::default();
    s.analytics
        .refresh_demographics(stub.as_ref(), 5000, &upstream, &sys())
        .await
        .unwrap();
    let r =
        s.db.one(Stmt::new(
            "SELECT deprivation_quintile FROM person_demographics WHERE person_id = $1",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        r.col::<Option<i16>>("deprivation_quintile").unwrap(),
        Some(10)
    );

    // Direct set_demographics also respects PAS_DEPRIVATION_BANDS=10.
    let err = s
        .analytics
        .set_demographics(id, Some("35-44"), Some(11), "manual", &sys())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("1 to 10"), "{err}");
}
