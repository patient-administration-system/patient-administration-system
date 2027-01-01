//! What happens when a write or a neighbour fails at the worst moment (FND-69): a message that went but could not be
//! marked as sent, one that did not go and could not be marked as failed, person-service gone in the middle of a run,
//! and an audit log that cannot record who read it. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use async_trait::async_trait;
use axum::{
    Json, Router,
    body::Body,
    http::{Request, StatusCode},
    routing::get,
};
use jiff::Timestamp;
use patient_administration_system::api::rest::AppState;
use patient_administration_system::communication::ladder::LadderService;
use patient_administration_system::communication::reminders::ReminderService;
use patient_administration_system::communication::{CommunicationService, MessageSender};
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::hl7v2::ack::{AckCode, Inbound, ack_to};
use patient_administration_system::hl7v2::dedupe;
use patient_administration_system::models::appointment::{Appointment, CancellationReason};
use patient_administration_system::models::communication::DeliveryChannel;
use patient_administration_system::upstream::HttpPersonClient;
use patient_administration_system::writeback::{ReplyAction, ReplyRequest};
use patient_administration_system::{Error, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::Notify;
use tower::ServiceExt;
use uuid::Uuid;

/// A mail carrier that counts what it is given, and takes it or not.
struct Carrier {
    given: AtomicUsize,
    takes: bool,
}

#[async_trait]
impl MessageSender for Carrier {
    async fn send(&self, _to: &str, _subject: &str, _body: &str) -> Result<()> {
        self.given.fetch_add(1, Ordering::SeqCst);
        if self.takes {
            Ok(())
        } else {
            Err(Error::upstream("the carrier is down"))
        }
    }
}

/// Person-service, which answers the first `healthy` requests and none after them until it is `mended`.
struct Persons {
    asked: AtomicUsize,
    healthy: usize,
    mended: AtomicBool,
}

/// Its address, for a client.
async fn serve(persons: Arc<Persons>) -> HttpPersonClient {
    // Whatever the route is, the person's id is its last part.
    let answer = move |uri: axum::http::Uri| {
        let persons = persons.clone();
        let id = uri.path().rsplit('/').next().unwrap_or("").to_string();
        async move {
            let n = persons.asked.fetch_add(1, Ordering::SeqCst);
            if n >= persons.healthy && !persons.mended.load(Ordering::SeqCst) {
                return Err(StatusCode::INTERNAL_SERVER_ERROR);
            }
            Ok(Json(serde_json::json!({
                "success": true,
                "data": { "id": id, "telecom": [{ "system": "email", "value": "ada@example.test" }] }
            })))
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().fallback(get(answer));
    tokio::spawn(async move { axum::serve(listener, app).await });
    HttpPersonClient::new(format!("http://{address}"), Duration::from_secs(5), None).unwrap()
}

/// A ladder that sends by `carrier` alone, and an appointment whose main reminder is due.
async fn ladder(
    s: &AppState,
    carrier: Arc<Carrier>,
    persons: Arc<Persons>,
) -> (LadderService, Appointment) {
    let schedule = common::new_schedule(&s.db).await;
    let slot = common::free_slot_in_hours(&s.db, schedule.id, 144).await;
    let a = s
        .scheduling
        .book_slot(slot.id, Uuid::new_v4(), &UserContext::system())
        .await
        .unwrap();
    let communication = CommunicationService::new(s.db.clone(), s.publisher.clone())
        .with_person_client(Arc::new(serve(persons).await))
        .with_sender(DeliveryChannel::Email, carrier);
    (LadderService::new(s.db.clone(), Arc::new(communication)), a)
}

fn well() -> Arc<Persons> {
    Arc::new(Persons {
        asked: AtomicUsize::new(0),
        healthy: usize::MAX,
        mended: AtomicBool::new(true),
    })
}

/// NFR-19, NFR-25: nobody can know whether a message went when its letter could not be marked, so it is not sent again,
/// whether the carrier took it or not.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_whose_outcome_cannot_be_kept_is_not_sent_again() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    for takes in [true, false] {
        let carrier = Arc::new(Carrier {
            given: AtomicUsize::new(0),
            takes,
        });
        let (ladder, a) = ladder(&s, carrier.clone(), well()).await;
        for sql in [
            format!(
                "CREATE OR REPLACE FUNCTION fnd69_fail() RETURNS trigger AS $$ BEGIN \
                   IF NEW.appointment_id = '{}' THEN RAISE EXCEPTION 'letter not marked (fnd69)'; END IF; \
                   RETURN NEW; END $$ LANGUAGE plpgsql",
                a.id
            ),
            "CREATE OR REPLACE TRIGGER fnd69 BEFORE UPDATE ON generated_letters \
             FOR EACH ROW EXECUTE FUNCTION fnd69_fail()"
                .to_string(),
        ] {
            s.db.batch(&sql).await.unwrap();
        }
        let first = ladder.run_for(vec![a.clone()], Timestamp::now()).await;
        // The run was cut off before it logged its step: only the letter, still `pending`, tells of the send.
        s.db.run(Stmt::new(
            "DELETE FROM reminder_steps WHERE appointment_id = $1",
            [a.id.into()],
        ))
        .await
        .unwrap();
        let second = ladder.run_for(vec![a.clone()], Timestamp::now()).await;
        s.db.batch("DROP TRIGGER fnd69 ON generated_letters")
            .await
            .unwrap();
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!(
            (first.sent, first.failed),
            (0, 1),
            "takes {takes}: {first:?}"
        );
        assert_eq!(second.sent, 0, "takes {takes}: not called sent");
        assert_eq!(carrier.given.load(Ordering::SeqCst), 1, "takes {takes}");
        let failed = s
            .db
            .count(Stmt::new(
                "SELECT count(*) AS n FROM reminder_steps WHERE appointment_id = $1 AND outcome = 'failed'",
                [a.id.into()],
            ))
            .await
            .unwrap();
        assert_eq!(failed, 1, "takes {takes}: a person can see it");
    }
}

/// NOT-4: person-service may go away between any two questions of one run. The step stays due and the patient gets the
/// one message once it is back.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_reminder_outlives_person_service_going_away_at_any_point_of_the_run() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let mut stopped = 0;
    for healthy in 0..6 {
        let carrier = Arc::new(Carrier {
            given: AtomicUsize::new(0),
            takes: true,
        });
        let persons = Arc::new(Persons {
            asked: AtomicUsize::new(0),
            healthy,
            mended: AtomicBool::new(false),
        });
        let (ladder, a) = ladder(&s, carrier.clone(), persons.clone()).await;
        // Whether the run as a whole is an error or a report is not the point; what the patient gets is.
        let first = ladder.run_for(vec![a.clone()], Timestamp::now()).await;
        let sent = carrier.given.load(Ordering::SeqCst);
        if persons.asked.load(Ordering::SeqCst) > healthy {
            assert_eq!(
                sent,
                0,
                "after {healthy} answers: {:?}",
                first.map(|r| r.sent)
            );
            stopped += 1;
        }
        persons.mended.store(true, Ordering::SeqCst);
        ladder
            .run_for(vec![a.clone()], Timestamp::now())
            .await
            .unwrap();
        assert_eq!(
            carrier.given.load(Ordering::SeqCst),
            1,
            "after {healthy} answers"
        );
    }
    assert!(stopped >= 2, "it went away in the middle of {stopped} runs");
}

/// FR-19: who reads the audit log is itself recorded, and when it cannot be, nothing is shown.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_audit_log_is_not_shown_to_somebody_whose_reading_cannot_be_recorded() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    for sql in [
        "CREATE OR REPLACE FUNCTION fnd69_audit() RETURNS trigger AS $$ BEGIN \
           IF NEW.user_id = 'fnd69-unrecorded' THEN RAISE EXCEPTION 'audit insert refused (fnd69)'; END IF; \
           RETURN NEW; END $$ LANGUAGE plpgsql",
        "CREATE OR REPLACE TRIGGER fnd69_audit BEFORE INSERT ON audit_log \
         FOR EACH ROW EXECUTE FUNCTION fnd69_audit()",
    ] {
        s.db.batch(sql).await.unwrap();
    }
    let app = patient_administration_system::api::rest::router(s.clone());
    let read = async |who: &str, path: &str| {
        let req = Request::get(path)
            .header("x-user-id", who)
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(req).await.unwrap().status()
    };
    let window = "from=2020-01-01T00:00:00Z&to=2020-01-02T00:00:00Z";
    let mut seen = Vec::new();
    for path in [
        format!("/api/audit/actor?user_id=x&{window}"),
        format!("/api/audit/balp?{window}"),
        format!("/api/audit/export?{window}"),
    ] {
        let ordinary = read("fnd69-ordinary", &path).await;
        let unrecorded = read("fnd69-unrecorded", &path).await;
        seen.push((path, ordinary, unrecorded));
    }
    s.db.batch("DROP TRIGGER fnd69_audit ON audit_log")
        .await
        .unwrap();
    for (path, ordinary, unrecorded) in seen {
        assert_eq!(ordinary, StatusCode::OK, "{path}");
        assert!(unrecorded.is_server_error(), "{path}: {unrecorded}");
    }
}

/// Every `op` on `table` that `when` is true of fails from now on. `mend` ends it.
async fn break_writes(s: &AppState, (table, op): (&str, &str), when: &str) {
    for sql in [
        format!(
            "CREATE OR REPLACE FUNCTION fnd69_{table}() RETURNS trigger AS $$ BEGIN \
               IF {when} THEN RAISE EXCEPTION 'refused (fnd69)'; END IF; RETURN NEW; END $$ LANGUAGE plpgsql"
        ),
        format!(
            "CREATE OR REPLACE TRIGGER fnd69_{table} BEFORE {op} ON {table} \
             FOR EACH ROW EXECUTE FUNCTION fnd69_{table}()"
        ),
    ] {
        s.db.batch(&sql).await.unwrap();
    }
}

async fn mend(s: &AppState, table: &str) {
    let sql = format!(
        "DROP TRIGGER IF EXISTS fnd69_{table} ON {table}; DROP FUNCTION IF EXISTS fnd69_{table}()"
    );
    s.db.batch(&sql).await.unwrap();
}

/// HUB-8, NFR-31: what was done is answered as done though the answer could not be kept, and sending it again does not
/// do it again.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn what_was_done_is_not_done_again_when_its_answer_could_not_be_kept() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let caller = format!("fnd69-{}", Uuid::new_v4());
    let schedule = common::new_schedule(&s.db).await;
    let slot = common::free_slot(&s.db, schedule.id, 30).await;
    let app = patient_administration_system::api::rest::router(s.clone());
    let person = Uuid::new_v4();
    let book = async || {
        let req = Request::post(format!("/api/slots/{}/book", slot.id))
            .header("content-type", "application/json")
            .header("x-user-id", &caller)
            .header("idempotency-key", "one")
            .body(Body::from(format!(r#"{{"person_id":"{person}"}}"#)))
            .unwrap();
        app.clone().oneshot(req).await.unwrap().status()
    };
    let when = format!("NEW.caller LIKE '%{caller}%'");
    break_writes(&s, ("idempotency_keys", "UPDATE"), &when).await;
    let first = book().await;
    mend(&s, "idempotency_keys").await;
    let again = book().await;
    assert!(first.is_success(), "{first}");
    assert_eq!(again, StatusCode::CONFLICT);
    let booked = "SELECT count(*) AS n FROM appointments WHERE slot_id = $1";
    let booked = s.db.count(Stmt::new(booked, [slot.id.into()])).await;
    assert_eq!(booked.unwrap(), 1);

    // The same for a message.
    let sender = format!("S{}", Uuid::new_v4().simple());
    let inbound = Inbound {
        sending_app: sender.clone(),
        control_id: "1".into(),
        ..Inbound::unknown()
    };
    let done = std::sync::Arc::new(AtomicUsize::new(0));
    let send = async || {
        let (done, message) = (done.clone(), inbound.clone());
        let work = async move {
            done.fetch_add(1, Ordering::SeqCst);
            ack_to(&message, AckCode::Accept, Some("done"))
        };
        dedupe::guarded(&s.db, &inbound, work).await
    };
    let when = format!("NEW.sending_app = '{sender}'");
    break_writes(&s, ("hl7_inbound_messages", "UPDATE"), &when).await;
    let first = send().await;
    mend(&s, "hl7_inbound_messages").await;
    let again = send().await;
    assert!(first.contains("MSA|AA|"), "{first}");
    assert!(again.contains("MSA|AE|"), "{again}");
    assert_eq!(done.load(Ordering::SeqCst), 1);
}

/// CAP-15: a ride is an extra. When it can be neither asked for nor cancelled here, the visit is still confirmed, and
/// still cancelled.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_visit_is_confirmed_and_cancelled_though_its_ride_cannot_be_written() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let (person, ctx) = (Uuid::new_v4(), UserContext::system());
    let schedule = common::new_schedule(&s.db).await;
    let t = &s.transport;
    t.set_eligible(person, "Dr A", "criteria met", &ctx)
        .await
        .unwrap();
    t.record_consent(person, "Nurse B", "Art. 6(1)(e)", &ctx)
        .await
        .unwrap();
    let mut visits = Vec::new();
    for days in [5, 6] {
        let slot = common::free_slot(&s.db, schedule.id, days).await;
        let a = s.scheduling.book_slot(slot.id, person, &ctx).await;
        visits.push(a.unwrap().id);
    }
    let confirm = async |id: Uuid| {
        let reply = ReplyRequest {
            message_id: format!("m-{}", Uuid::new_v4()),
            action: ReplyAction::Confirm,
            appointment_id: id,
            person_id: person,
            channel: Some("sms".into()),
            barrier_code: None,
            new_slot_id: None,
            modality: None,
            received_at: None,
        };
        s.writeback.apply(reply, &ctx).await
    };
    // The second has its ride (written down as not booked: no provider here) before the writes fail.
    let ready = confirm(visits[1]).await;
    let when = format!("NEW.person_id = '{person}'");
    break_writes(&s, ("transport_bookings", "INSERT OR UPDATE"), &when).await;
    let confirmed = confirm(visits[0]).await;
    let why = CancellationReason::PatientRequest;
    let cancelled = s.scheduling.cancel(visits[1], why, &ctx).await;
    mend(&s, "transport_bookings").await;
    assert_eq!(ready.unwrap().reject_reason, None);
    assert_eq!(confirmed.unwrap().reject_reason, None);
    cancelled.unwrap();
    for (id, sql) in [
        (visits[0], "status = 'booked' AND confirmed_at IS NOT NULL"),
        (visits[1], "status = 'cancelled'"),
    ] {
        let sql = format!("SELECT count(*) AS n FROM appointments WHERE id = $1 AND {sql}");
        assert_eq!(s.db.count(Stmt::new(sql, [id.into()])).await.unwrap(), 1);
    }
}

/// HUB-6, NFR-34: a database that answers, and whose tables cannot be read, is not a healthy one.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn health_is_not_ok_when_the_database_answers_and_cannot_be_read() {
    let url = common::database_url().unwrap();
    let s = common::build_state(&url).await;
    let name = format!("fnd69_{}", Uuid::new_v4().simple());
    s.db.batch(&format!("CREATE DATABASE {name}"))
        .await
        .unwrap();
    let bare = common::build_state(&common::with_database(&url, &name)).await;
    let app = patient_administration_system::api::rest::router(bare.clone());
    let req = Request::get("/api/health").body(Body::empty()).unwrap();
    let answer = app.oneshot(req).await.unwrap();
    let body = axum::body::to_bytes(answer.into_body(), 1 << 20)
        .await
        .unwrap();
    bare.db.close().await;
    s.db.batch(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .await
        .unwrap();
    let health: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["data"]["status"], "degraded", "{health}");
    assert_eq!(health["data"]["database"], "unreadable", "{health}");
}

/// NFR-19: a second reminder run that comes while the first looks up the patient's address leaves the patient to it, and a
/// later one with an old list sends nothing, also when the letter could not be marked as sent.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn two_reminder_runs_that_meet_send_one_message() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let schedule = common::new_schedule(&s.db).await;
    for marked in [true, false] {
        let slot = common::free_slot(&s.db, schedule.id, if marked { 5 } else { 6 }).await;
        let a = s
            .scheduling
            .book_slot(slot.id, Uuid::new_v4(), &UserContext::system())
            .await
            .unwrap();
        // Person-service, which says when it is asked and answers when it is let.
        let gate = Arc::new((Notify::new(), Notify::new()));
        let at_gate = gate.clone();
        let app = Router::new().fallback(get(move |uri: axum::http::Uri| {
            let gate = at_gate.clone();
            async move {
                gate.0.notify_one();
                gate.1.notified().await;
                gate.1.notify_one();
                let id = uri.path().rsplit('/').next().unwrap_or("").to_string();
                Json(serde_json::json!({
                    "success": true,
                    "data": { "id": id, "telecom": [{ "system": "email", "value": "ada@example.test" }] }
                }))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let people = HttpPersonClient::new(address, Duration::from_secs(10), None).unwrap();
        let carrier = Arc::new(Carrier {
            given: AtomicUsize::new(0),
            takes: true,
        });
        let communication = CommunicationService::new(s.db.clone(), s.publisher.clone())
            .with_person_client(Arc::new(people))
            .with_sender(DeliveryChannel::Email, carrier.clone());
        let reminders = ReminderService::new(s.db.clone(), Arc::new(communication));
        let templates = reminders.ensure_default_templates().await.unwrap();
        let run = async || {
            let (due, now) = (vec![a.clone()], Timestamp::now());
            reminders
                .remind(&templates, &[DeliveryChannel::Email], due, now)
                .await
        };
        if !marked {
            let when = format!("NEW.appointment_id = '{}'", a.id);
            break_writes(&s, ("generated_letters", "UPDATE"), &when).await;
        }
        let (first, second) = tokio::join!(run(), async {
            gate.0.notified().await;
            let second = run().await;
            gate.1.notify_one();
            second
        });
        let third = run().await;
        mend(&s, "generated_letters").await;
        assert_eq!(first.unwrap().sent, 1, "marked {marked}");
        assert_eq!(second.unwrap().in_progress, 1, "marked {marked}");
        assert_eq!(third.unwrap().sent, 0, "marked {marked}");
        assert_eq!(carrier.given.load(Ordering::SeqCst), 1, "marked {marked}");
    }
}
