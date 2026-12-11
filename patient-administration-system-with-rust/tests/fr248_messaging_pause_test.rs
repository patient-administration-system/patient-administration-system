//! FR-248: one switch that stops every outgoing message to patients. Needs PostgreSQL:
//! `cargo test -- --ignored`.
//!
//! The pause is one row for the whole database, so this test lifts it before it asserts anything else and
//! again when it ends; the database tests run one at a time.

use crate::common;

use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::communication::MessageSender;
use patient_administration_system::communication::pause;
use patient_administration_system::communication::reminders::ReminderService;
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::models::appointment::{Appointment, AppointmentStatus};
use patient_administration_system::models::communication::DeliveryChannel;
use patient_administration_system::upstream::{Person, StubPersonClient};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;
use uuid::Uuid;

type Log = Arc<Mutex<Vec<String>>>;

struct Capture(Log);

#[async_trait]
impl MessageSender for Capture {
    fn is_enabled(&self) -> bool {
        true
    }
    async fn send(
        &self,
        to: &str,
        _subject: &str,
        _body: &str,
    ) -> patient_administration_system::Result<()> {
        self.0.lock().unwrap().push(to.to_string());
        Ok(())
    }
}

async fn call(
    app: &axum::Router,
    method: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri("/api/admin/messaging/pause")
        .header("x-user-id", who);
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let r = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = r.status();
    let bytes = to_bytes(r.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// A patient with a phone number and a booked appointment two hours away, and a sender that records.
async fn world() -> (AppState, Uuid, String, Log) {
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let person = Uuid::new_v4();
    let phone = format!("+447{:09}", Uuid::new_v4().as_u128() % 1_000_000_000);
    let mut data = serde_json::Map::new();
    data.insert("name".into(), json!({ "given": "Ada" }));
    data.insert(
        "telecom".into(),
        json!([{ "system": "phone", "value": phone }]),
    );
    let stub = Arc::new(StubPersonClient::new());
    stub.insert(Person { id: person, data });
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub)
        .with_sender(DeliveryChannel::Sms, Arc::new(Capture(log.clone())));
    let start = Timestamp::now() + SignedDuration::from_hours(2);
    let mut a = Appointment::new(person, start, start + SignedDuration::from_mins(30));
    a.status = AppointmentStatus::Booked;
    AppointmentRepository::create(&s.db, &a).await.unwrap();
    (s, person, phone, log)
}

fn sent_to(log: &Log, phone: &str) -> usize {
    log.lock().unwrap().iter().filter(|t| *t == phone).count()
}

async fn remind(s: &AppState) {
    ReminderService::new(s.db.clone(), s.communication.clone())
        .with_quiet_hours(None)
        .run_once(Timestamp::now(), SignedDuration::from_hours(24))
        .await
        .unwrap();
}

async fn audit_actions(s: &AppState, who: &str) -> Vec<String> {
    use patient_administration_system::db::row::RowExt;
    use patient_administration_system::db::sql::{Conn, Stmt};
    s.db.all(Stmt::new(
        "SELECT action FROM audit_log WHERE entity_type = 'messaging_pause' AND user_id = $1 ORDER BY at, id",
        [who.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|r| r.col::<String>("action").unwrap())
    .collect()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn while_messages_are_paused_nothing_is_sent_and_what_was_due_goes_out_after() {
    let (s, person, phone, log) = world().await;
    pause::resume(&s.db).await.unwrap();
    let app = patient_administration_system::api::rest::router(s.clone());
    let admin = format!("admin-{}", Uuid::new_v4());

    // Not paused to begin with; a pause needs a reason.
    let (st, v) = call(&app, "GET", &admin, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["paused"], false, "{v}");
    let (st, v) = call(&app, "PUT", &admin, Some(json!({ "reason": "   " }))).await;
    assert!(st.is_client_error(), "{st} {v}");
    assert!(!pause::is_paused(&s.db).await.unwrap());

    // Paused: the state says who and why.
    let (st, v) = call(
        &app,
        "PUT",
        &admin,
        Some(json!({ "reason": "wrong clinic in the reminder text" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["paused"], true, "{v}");
    assert_eq!(v["data"]["paused_by"], admin.as_str(), "{v}");
    assert_eq!(
        v["data"]["reason"], "wrong clinic in the reminder text",
        "{v}"
    );
    // Pausing again keeps the first pause.
    let other = format!("admin-{}", Uuid::new_v4());
    let (st, v) = call(&app, "PUT", &other, Some(json!({ "reason": "me too" }))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["paused_by"], admin.as_str(), "{v}");

    // The metrics say so, for an alert on a pause that was forgotten.
    let text = patient_administration_system::metrics::render(&s.db)
        .await
        .unwrap();
    assert!(text.contains("\npas_messaging_paused 1\n"), "{text}");

    // The reminder job sends nothing, and records nothing against the appointment.
    remind(&s).await;
    assert_eq!(
        sent_to(&log, &phone),
        0,
        "a reminder went out during the pause"
    );

    // A message sent by hand is refused, and says why. A printed letter is not held back by the pause.
    let tpl = ReminderService::new(s.db.clone(), s.communication.clone())
        .ensure_default_template()
        .await
        .unwrap();
    let extra =
        json!({ "appointment": { "when": "Tue 3 Nov 09:30", "start": "2026-11-03T09:30:00Z" } });
    let err = s
        .communication
        .generate_letter(
            tpl.id,
            person,
            None,
            DeliveryChannel::Sms,
            extra.clone(),
            &UserContext::system(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("paused"), "{err}");
    assert_eq!(sent_to(&log, &phone), 0);
    let printed = s
        .communication
        .generate_letter(
            tpl.id,
            person,
            None,
            DeliveryChannel::Print,
            extra,
            &UserContext::system(),
        )
        .await;
    assert!(
        !matches!(&printed, Err(e) if e.to_string().contains("paused")),
        "a printed letter was held back by the pause: {printed:?}"
    );

    // Resumed: the reminder that was due goes out on the next pass.
    let (st, v) = call(&app, "DELETE", &admin, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["paused"], false, "{v}");
    remind(&s).await;
    assert_eq!(
        sent_to(&log, &phone),
        1,
        "the reminder due during the pause was lost"
    );
    let text = patient_administration_system::metrics::render(&s.db)
        .await
        .unwrap();
    assert!(text.contains("\npas_messaging_paused 0\n"), "{text}");
    // Resuming when not paused is not an error and writes no audit row.
    let (st, _) = call(&app, "DELETE", &admin, None).await;
    assert_eq!(st, StatusCode::OK);

    // The audit log has the pause and the resume, once each, and nothing for the pause that changed nothing.
    assert_eq!(audit_actions(&s, &admin).await, ["pause", "resume"]);
    assert!(audit_actions(&s, &other).await.is_empty());
    pause::resume(&s.db).await.unwrap();
}
