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
use patient_administration_system::communication::{CommunicationService, MessageSender};
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::models::appointment::Appointment;
use patient_administration_system::models::communication::DeliveryChannel;
use patient_administration_system::upstream::HttpPersonClient;
use patient_administration_system::{Error, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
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
