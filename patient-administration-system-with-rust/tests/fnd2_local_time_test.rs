//! FND-2 and FND-116 (FR-264): an HL7 v2 time with no offset is local time, and every time sent carries its offset. The
//! tests run with `PAS_TIMEZONE=Europe/London` (`.cargo/config.toml`).

use crate::common;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use patient_administration_system::api::rest::{AppState, router};
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::hl7v2::mllp;
use patient_administration_system::streaming::{DomainEvent, EventPublisher, Hl7v2MllpPublisher};
use patient_administration_system::upstream::StubPersonClient;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;
use uuid::Uuid;

async fn world() -> (AppState, Arc<StubPersonClient>) {
    let people = Arc::new(StubPersonClient::new());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(people.clone());
    (s, people)
}

/// Send a booking for a new patient at this SCH-11 time, and give the answer.
async fn book(s: &AppState, start: &str) -> String {
    let tag = Uuid::new_v4().simple().to_string();
    let body = format!(
        "MSH|^~\\&|EMR|CLINIC|PAS|HOSP|20270601120000||SIU^S12|{tag}|P|2.5\r\
         SCH|P{tag}||||||visit||30|min|^^^{start}\rPID|1||M{tag}^^^HOSP^MR||Lovelace^Ada||19900115|F\r"
    );
    let r = router(s.clone())
        .oneshot(
            Request::post("/api/hl7/v2/schedule-book")
                .header("content-type", "application/hl7-v2")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    String::from_utf8(to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_summer_booking_is_stored_in_local_time_and_sent_back_with_its_offset() {
    let (s, people) = world().await;
    let ack = book(&s, "202707010930").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let msh = ack.split('\r').next().unwrap();
    assert!(msh.split('|').nth(6).unwrap().ends_with("+0000"), "{msh}");
    let at = ack.find("filler=").unwrap() + 7;
    let id = Uuid::parse_str(&ack[at..at + 36]).unwrap();
    let appt = AppointmentRepository::find_by_id(&s.db, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(appt.start_datetime.to_string(), "2027-07-01T08:30:00Z");

    let row = s
        .db
        .one(Stmt::new(
            "SELECT payload FROM outbox_events WHERE event_type = 'AppointmentBooked' AND payload->>'appointment_id' = $1::uuid::text",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (mut r, mut w) = stream.into_split();
        let frame = mllp::read_frame(&mut r).await.unwrap().unwrap();
        let ack = b"MSH|^~\\&|X|Y|PAS|HOSP|20261116||ACK|1|P|2.5\rMSA|AA|1\r";
        mllp::write_frame(&mut w, ack).await.unwrap();
        w.shutdown().await.unwrap();
        String::from_utf8(frame).unwrap()
    });
    Hl7v2MllpPublisher::new(s.db.clone(), addr, "PAS", "EMR")
        .with_person_client(people)
        .publish(DomainEvent::new(
            "AppointmentBooked",
            row.col("payload").unwrap(),
        ))
        .await
        .unwrap();
    let frame = peer.await.unwrap();
    let field = |segment: &str, n: usize| {
        let line = frame.split('\r').find(|l| l.starts_with(segment)).unwrap();
        line.split('|').nth(n).unwrap_or("").to_string()
    };
    assert_eq!(
        field("SCH", 11),
        "^^^20270701093000+0100^20270701100000+0100"
    );
    assert_eq!(
        (field("SCH", 9), field("SCH", 10)),
        ("30".into(), "min".into())
    );
    assert_eq!(field("AIS", 4), "20270701093000+0100");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_time_the_clocks_skip_is_refused_and_one_they_repeat_is_the_first() {
    let (s, _) = world().await;
    let ack = book(&s, "202703280130").await;
    assert!(ack.contains("MSA|AE") && ack.contains("clocks"), "{ack}");
    let ack = book(&s, "202710310130").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let at = ack.find("filler=").unwrap() + 7;
    let id = Uuid::parse_str(&ack[at..at + 36]).unwrap();
    let appt = AppointmentRepository::find_by_id(&s.db, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(appt.start_datetime.to_string(), "2027-10-31T00:30:00Z");
}
