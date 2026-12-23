//! NFR-41: time entry is blocked while no time zone is set, and an unrecognised name is an error.
//!
//! One test needs no database; the other does (`cargo test -- --ignored`). Each is the only one of its kind in
//! this binary, so changing `PAS_TIMEZONE` here cannot race another test.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::{AppState, router};
use patient_administration_system::communication::reminders::ReminderService;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::inbound::messages::timezone;
use patient_administration_system::upstream::StubPersonClient;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

fn set_zone(zone: Option<&str>) {
    // SAFETY: the only test of its kind in this binary; nothing else reads the environment while it runs.
    unsafe {
        match zone {
            Some(z) => std::env::set_var("PAS_TIMEZONE", z),
            None => std::env::remove_var("PAS_TIMEZONE"),
        }
    }
}

#[test]
fn no_zone_is_asked_for_and_an_unrecognised_name_is_a_different_error_that_names_it() {
    let _zone = common::RestoreEnv::new("PAS_TIMEZONE");
    set_zone(None);
    let unset = timezone().unwrap_err().to_string();
    assert!(unset.contains("a time zone is needed"), "{unset}");
    set_zone(Some("   "));
    assert!(timezone().is_err(), "blank is not set");

    set_zone(Some("Mars/Olympus"));
    let bad = timezone().unwrap_err().to_string();
    assert!(bad.contains("Mars/Olympus"), "{bad}");
    assert!(!bad.contains("is needed"), "not the unset case: {bad}");
    let start = patient_administration_system::config::env::validate()
        .unwrap_err()
        .to_string();
    assert!(
        start.contains("PAS_TIMEZONE") && start.contains("Mars/Olympus"),
        "{start}"
    );

    set_zone(Some("Pacific/Auckland"));
    assert_eq!(timezone().unwrap().iana_name(), Some("Pacific/Auckland"));
}

struct World {
    s: AppState,
    sender: String,
    bed_code: String,
    mrn: String,
}

async fn world() -> World {
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(StubPersonClient::new()));
    let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
    let (fac, ward, room, bed) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let bed_code = format!("BED-{tag}");
    for (sql, binds) in [
        (
            "INSERT INTO facilities (id, name, code, address, active, created_at, updated_at) VALUES ($1,$2,$3,'{}'::jsonb,true,now(),now())",
            vec![
                fac.into(),
                format!("nfr41-{tag}").into(),
                format!("F{tag}").into(),
            ],
        ),
        (
            "INSERT INTO wards (id, facility_id, name, code, capacity, active, created_at, updated_at) VALUES ($1,$2,$3,$4,2,true,now(),now())",
            vec![
                ward.into(),
                fac.into(),
                format!("W{tag}").into(),
                format!("W{tag}").into(),
            ],
        ),
        (
            "INSERT INTO rooms (id, ward_id, name, code, active, created_at, updated_at) VALUES ($1,$2,$3,$4,true,now(),now())",
            vec![
                room.into(),
                ward.into(),
                "r".into(),
                format!("R{tag}").into(),
            ],
        ),
        (
            "INSERT INTO beds (id, room_id, name, code, status, created_at, updated_at) VALUES ($1,$2,$3,$4,'available',now(),now())",
            vec![bed.into(), room.into(), "b".into(), bed_code.clone().into()],
        ),
    ] {
        s.db.run(Stmt::new(sql, binds)).await.unwrap();
    }
    World {
        s,
        sender: format!("EMR-{tag}"),
        bed_code,
        mrn: format!("MRN-{tag}"),
    }
}

async fn admissions(w: &World) -> i64 {
    let row = w
        .s
        .db
        .count(Stmt::new(
            "SELECT count(*) AS n FROM admissions a JOIN beds b ON b.id = a.bed_id WHERE b.code = $1",
            [w.bed_code.clone().into()],
        ))
        .await
        .unwrap();
    row as i64
}

async fn send(
    s: &AppState,
    method: &str,
    path: &str,
    kind: &str,
    body: &str,
) -> (StatusCode, String) {
    let resp = router(s.clone())
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", kind)
                .header("x-user-id", "ward-clerk")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn absences(s: &AppState, owner: Uuid) -> i64 {
    let n =
        s.db.count(Stmt::new(
            "SELECT count(*) AS n FROM staff_absences WHERE owner_id = $1",
            [owner.into()],
        ))
        .await
        .unwrap();
    i64::try_from(n).unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn with_no_zone_a_time_is_refused_and_nothing_is_saved_and_with_one_it_is_taken() {
    let _zone = common::RestoreEnv::new("PAS_TIMEZONE");
    let w = world().await;
    let owner = Uuid::new_v4();
    let absence = format!(
        r#"{{"owner_kind":"practitioner","owner_id":"{owner}","starts_at":"2031-03-04T09:00:00+01:00","ends_at":"2031-03-04T17:00:00+01:00"}}"#
    );
    let control = format!("N-{}", Uuid::new_v4().simple());
    let admit = format!(
        "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||ADT^A01|{control}|P|2.5\r\
         EVN|A01|20261116120000\r\
         PID|1||{}^^^HOSP^MR||Lovelace^Ada||19900115|F\r\
         PV1|1|I|^^{}\r",
        w.sender, w.mrn, w.bed_code
    );

    set_zone(None);
    // A time from another system through the API, with its own offset: still refused.
    let (status, body) = send(&w.s, "POST", "/api/absences", "application/json", &absence).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("time_zone_required"), "{body}");
    assert!(body.contains("a time zone is needed"), "{body}");
    assert_eq!(absences(&w.s, owner).await, 0);
    // In a message: AE, so the sender keeps it.
    let (_, ack) = send(
        &w.s,
        "POST",
        "/api/hl7/v2/admit",
        "application/hl7-v2",
        &admit,
    )
    .await;
    assert!(ack.contains(&format!("MSA|AE|{control}|")), "{ack}");
    assert!(ack.contains("a time zone is needed"), "{ack}");
    assert_eq!(admissions(&w).await, 0);
    // A time is not shown on a guessed clock either, and no reminder run starts.
    let (status, body) = send(
        &w.s,
        "GET",
        "/api/suspicion-profile",
        "application/json",
        "",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        ReminderService::new(w.s.db.clone(), w.s.communication.clone())
            .run_once(jiff::Timestamp::now(), jiff::SignedDuration::from_hours(24))
            .await
            .is_err()
    );
    // A write with no time in it is not the guard's business.
    let (_, body) = send(&w.s, "POST", "/api/absences", "application/json", "{}").await;
    assert!(!body.contains("time_zone_required"), "{body}");
    // One too long to look through is not let past unread.
    let long = format!(r#"{{"note":"{}"}}"#, "x".repeat(5 << 20));
    let (status, body) = send(&w.s, "POST", "/api/absences", "application/json", &long).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // A name that is not a zone, set in a running server: the server's fault, and nothing is saved.
    set_zone(Some("Mars/Olympus"));
    let (status, body) = send(&w.s, "POST", "/api/absences", "application/json", &absence).await;
    assert!(status.is_server_error(), "{status}: {body}");
    assert_eq!(absences(&w.s, owner).await, 0);

    set_zone(Some("Europe/Paris"));
    let (status, body) = send(&w.s, "POST", "/api/absences", "application/json", &absence).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(absences(&w.s, owner).await, 1);
    // The same message, sent again, is now taken.
    let (_, ack) = send(
        &w.s,
        "POST",
        "/api/hl7/v2/admit",
        "application/hl7-v2",
        &admit,
    )
    .await;
    assert!(ack.contains(&format!("MSA|AA|{control}")), "{ack}");
    assert_eq!(admissions(&w).await, 1);
}
