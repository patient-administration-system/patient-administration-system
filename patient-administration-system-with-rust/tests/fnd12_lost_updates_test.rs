//! FND-12 (NFR-27): a change that writes the whole appointment back reads it under its lock, so a cancellation being saved
//! at the same moment is waited for and never undone. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::{AppState, router};
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::sql::{Conn, Stmt, Transact};
use patient_administration_system::models::appointment::{
    Appointment, AppointmentStatus, CancellationReason,
};
use patient_administration_system::upstream::StubPersonClient;
use patient_administration_system::virtual_visits::VirtualVisitService;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

async fn state() -> AppState {
    common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(StubPersonClient::new()))
}

/// Send an SIU message about the patient `mrn`; the acknowledgement.
async fn siu(s: &AppState, path: &str, event: &str, mrn: &str, sch: &str) -> String {
    let body = format!(
        "MSH|^~\\&|EMR|CLINIC|PAS|HOSP|20260105||SIU^{event}|{}|P|2.5\r{sch}\r\
         PID|1||{mrn}^^^HOSP^MR||Lovelace^Ada||19900115|F\r",
        Uuid::new_v4().simple(),
    );
    let req = Request::post(format!("/api/hl7/v2/{path}"))
        .header("content-type", "application/hl7-v2")
        .body(Body::from(body))
        .unwrap();
    let res = router(s.clone()).oneshot(req).await.unwrap();
    let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn read(s: &AppState, id: Uuid) -> Appointment {
    let found = AppointmentRepository::find_by_id(&s.db, id).await.unwrap();
    found.unwrap()
}

/// An appointment made by HL7 for the patient `mrn`.
async fn by_message(s: &AppState, mrn: &str) -> Uuid {
    let start = (Timestamp::now() + SignedDuration::from_hours(24 * 30))
        .strftime("%Y%m%d%H%M%S+0000")
        .to_string();
    let sch = format!(
        "SCH|P-{}||||||visit||30|min|^^^{start}",
        Uuid::new_v4().simple()
    );
    let ack = siu(s, "schedule-book", "S12", mrn, &sch).await;
    let at = ack.find("filler=").unwrap_or_else(|| panic!("{ack}")) + 7;
    Uuid::parse_str(&ack[at..at + 36]).unwrap()
}

/// Run `change` while a cancellation of `id` is written and not yet saved; the appointment afterwards.
async fn while_cancelling<F>(s: &AppState, id: Uuid, change: F) -> Appointment
where
    F: Future<Output = ()> + Send + 'static,
{
    let txn = s.db.begin_txn().await.unwrap();
    txn.run(Stmt::new(
        "UPDATE appointments SET status = 'cancelled', cancelled_at = now(), updated_at = now() WHERE id = $1",
        [id.into()],
    ))
    .await
    .unwrap();
    let mut running = tokio::spawn(change);
    let waited = tokio::time::timeout(Duration::from_millis(700), &mut running).await;
    txn.commit().await.unwrap();
    if waited.is_err() {
        running.await.unwrap();
    }
    read(s, id).await
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_cancellation_being_saved_is_never_undone() {
    let s = state().await;
    let mrn = format!("M{}", Uuid::new_v4().simple());

    // SIU^S14, a modification.
    let id = by_message(&s, &mrn).await;
    let (s2, m2) = (s.clone(), mrn.clone());
    let after = while_cancelling(&s, id, async move {
        let ack = siu(
            &s2,
            "schedule-modify",
            "S14",
            &m2,
            &format!("SCH||{id}|||||new"),
        )
        .await;
        assert!(ack.contains("MSA|AE"), "{ack}");
    })
    .await;
    assert_eq!(after.status, AppointmentStatus::Cancelled, "S14");
    assert_eq!(after.reason.as_deref(), Some("visit"));

    let schedule = common::new_schedule(&s.db).await.id;
    let book = |days: i64| {
        let s = s.clone();
        async move {
            let slot = common::free_slot(&s.db, schedule, days).await;
            s.scheduling
                .book_slot(slot.id, Uuid::new_v4(), &sys())
                .await
                .unwrap()
                .id
        }
    };

    // Another cancellation: it is refused, and does not write its own reason over the first.
    let id = book(20).await;
    let s2 = s.clone();
    let after = while_cancelling(&s, id, async move {
        let why = CancellationReason::ProviderRequest;
        assert!(s2.scheduling.cancel(id, why, &sys()).await.is_err());
    })
    .await;
    assert_eq!(after.cancelled_by, None, "cancel");

    // A move to another slot.
    let id = book(21).await;
    let to = common::free_slot(&s.db, schedule, 22).await.id;
    let s2 = s.clone();
    let after = while_cancelling(&s, id, async move {
        assert!(s2.scheduling.rebook(id, to, &sys()).await.is_err());
    })
    .await;
    assert_eq!(after.status, AppointmentStatus::Cancelled, "rebook");
    assert_eq!(after.cancellation_reason, None, "rebook");

    // A video visit that did not connect.
    let id = book(23).await;
    s.db.run(Stmt::new(
        "UPDATE appointments SET modality = 'video' WHERE id = $1",
        [id.into()],
    ))
    .await
    .unwrap();
    let visits = VirtualVisitService::new(s.db.clone());
    let after = while_cancelling(&s, id, async move {
        assert!(visits.fall_back_to_phone(id, &sys()).await.is_err());
    })
    .await;
    assert_eq!(after.status, AppointmentStatus::Cancelled, "video");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_modification_that_gives_no_reason_keeps_the_one_there_is() {
    let s = state().await;
    let mrn = format!("M{}", Uuid::new_v4().simple());
    let id = by_message(&s, &mrn).await;
    for (reason, then) in [
        ("", "visit"),
        ("second look", "second look"),
        ("", "second look"),
    ] {
        let sch = format!("SCH||{id}|||||{reason}");
        let ack = siu(&s, "schedule-modify", "S14", &mrn, &sch).await;
        assert!(ack.contains("MSA|AA"), "{ack}");
        assert_eq!(read(&s, id).await.reason.as_deref(), Some(then));
    }
}
