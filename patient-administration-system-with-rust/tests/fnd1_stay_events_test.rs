//! FND-1 and FND-6 (NFR-32): the events of a hospital stay, as the service writes them, reach an HL7 v2 peer in order and
//! with the bed. Every payload here comes from the service, never from the test.

use crate::common;
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::entities::outbox_event;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::outbox::OutboxRepository;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::hl7v2::mllp;
use patient_administration_system::streaming::{DomainEvent, EventPublisher, Hl7v2MllpPublisher};
use patient_administration_system::upstream::{Person, StubPersonClient};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

struct World {
    s: AppState,
    publisher: Hl7v2MllpPublisher,
    seen: Arc<Mutex<Vec<String>>>,
    person: Uuid,
    /// Two beds on two wards: the id and `WARD^ROOM^BED^FACILITY`.
    beds: [(Uuid, String); 2],
}

/// A peer that keeps every frame and answers AA.
async fn peer() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (mut r, mut w) = stream.into_split();
            if let Ok(Some(frame)) = mllp::read_frame(&mut r).await {
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&frame).into_owned());
                let ack = b"MSH|^~\\&|X|Y|PAS|HOSP|20261116||ACK|1|P|2.5\rMSA|AA|1\r";
                let _ = mllp::write_frame(&mut w, ack).await;
                let _ = w.shutdown().await;
            }
        }
    });
    (addr, seen)
}

async fn world() -> World {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let person = Uuid::new_v4();
    let people = Arc::new(StubPersonClient::new());
    let mut data = serde_json::Map::new();
    data.insert(
        "name".into(),
        serde_json::json!({ "given": ["Ada"], "family": "Lovelace" }),
    );
    people.insert(Person { id: person, data });
    let mut beds = Vec::new();
    for _ in 0..2 {
        let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
        let (f, w, r, b) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        for stmt in [
            Stmt::new(
                "INSERT INTO facilities (id, name, code, address, active, created_at, updated_at) VALUES ($1,$2,$2,'{}'::jsonb,true,now(),now())",
                [f.into(), format!("F{tag}").into()],
            ),
            Stmt::new(
                "INSERT INTO wards (id, facility_id, name, code, capacity, active, created_at, updated_at) VALUES ($1,$2,$3,$3,2,true,now(),now())",
                [w.into(), f.into(), format!("W{tag}").into()],
            ),
            Stmt::new(
                "INSERT INTO rooms (id, ward_id, name, code, active, created_at, updated_at) VALUES ($1,$2,'r',$3,true,now(),now())",
                [r.into(), w.into(), format!("R{tag}").into()],
            ),
            Stmt::new(
                "INSERT INTO beds (id, room_id, name, code, status, created_at, updated_at) VALUES ($1,$2,'b','1','available',now(),now())",
                [b.into(), r.into()],
            ),
        ] {
            s.db.run(stmt).await.unwrap();
        }
        beds.push((b, format!("W{tag}^R{tag}^1^F{tag}")));
    }
    let (addr, seen) = peer().await;
    let publisher =
        Hl7v2MllpPublisher::new(s.db.clone(), addr, "PAS", "EMR").with_person_client(people);
    World {
        s,
        publisher,
        seen,
        person,
        beds: beds.try_into().unwrap(),
    }
}

impl World {
    /// This person's events that the dispatcher may send now.
    async fn due(&self) -> Vec<outbox_event::Model> {
        let person = self.person.to_string();
        OutboxRepository::fetch_due(&self.s.db, 1_000_000)
            .await
            .unwrap()
            .into_iter()
            .filter(|e| e.payload["person_id"] == person)
            .collect()
    }

    /// Send what is due, as the dispatcher does, until nothing is. Returns (trigger, PV1-3, PV1-6) of each frame.
    async fn deliver(&self) -> Vec<(String, String, String)> {
        loop {
            let due = self.due().await;
            if due.is_empty() {
                break;
            }
            for e in due {
                self.publisher
                    .publish(DomainEvent::new(e.event_type.clone(), e.payload.clone()))
                    .await
                    .unwrap_or_else(|err| panic!("{}: {err:?}", e.event_type));
                OutboxRepository::mark_published(&self.s.db, e.id)
                    .await
                    .unwrap();
            }
        }
        let frames = std::mem::take(&mut *self.seen.lock().unwrap());
        frames
            .iter()
            .map(|f| {
                let field = |segment: &str, n: usize| {
                    let line = f.split('\r').find(|l| l.starts_with(segment)).unwrap();
                    line.split('|').nth(n).unwrap_or("").to_string()
                };
                (field("MSH", 8), field("PV1", 3), field("PV1", 6))
            })
            .collect()
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_event_of_a_real_stay_reaches_the_peer_in_order_with_its_bed() {
    let w = world().await;
    let ctx = UserContext::system();
    let [(b1, at1), (b2, at2)] = w.beds.clone();
    let adt = &w.s.adt;
    let adm = adt.admit(w.person, b1, &ctx).await.unwrap().admission.id;
    adt.transfer(adm, b2, &ctx).await.unwrap();
    adt.cancel_transfer(adm, None, &ctx).await.unwrap();
    adt.start_leave(adm, None, &ctx).await.unwrap();
    adt.end_leave(adm, None, &ctx).await.unwrap();
    // Bed 2 is being cleaned after the transfer that was cancelled.
    w.s.resources
        .set_bed_status(
            b2,
            patient_administration_system::models::facility::BedStatus::Available,
            &ctx,
        )
        .await
        .unwrap();
    adt.transfer(adm, b2, &ctx).await.unwrap();
    adt.discharge(adm, &ctx).await.unwrap();
    adt.cancel_discharge(adm, &ctx).await.unwrap();
    adt.cancel_admission(adm, None, &ctx).await.unwrap();
    let none = String::new;
    let want = [
        ("ADT^A01", &at1, none()),
        ("ADT^A02", &at2, at1.clone()),
        ("ADT^A12", &at1, none()),
        ("ADT^A02", &at2, at1.clone()),
        ("ADT^A03", &at2, none()),
        ("ADT^A13", &at2, none()),
        ("ADT^A11", &at2, none()),
    ]
    .map(|(t, at, before)| (t.to_string(), at.clone(), before));
    assert_eq!(w.deliver().await, want);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn nothing_of_a_stay_is_sent_before_its_admission() {
    let w = world().await;
    let ctx = UserContext::system();
    let adm =
        w.s.adt
            .admit(w.person, w.beds[0].0, &ctx)
            .await
            .unwrap()
            .admission
            .id;
    w.s.adt.transfer(adm, w.beds[1].0, &ctx).await.unwrap();
    w.s.adt.discharge(adm, &ctx).await.unwrap();

    let types = |due: Vec<outbox_event::Model>| {
        due.into_iter()
            .map(|e| (e.event_type, e.id))
            .collect::<Vec<_>>()
    };
    let due = types(w.due().await);
    assert_eq!(due.len(), 1, "{due:?}");
    assert_eq!(due[0].0, "EncounterAdmitted");
    // Put off after a failure, and then given up on: the rest still waits.
    let db = &w.s.db;
    db.run(Stmt::new(
        "UPDATE outbox_events SET next_attempt_at = now() + interval '1 hour' WHERE id = $1",
        [due[0].1.into()],
    ))
    .await
    .unwrap();
    assert!(w.due().await.is_empty());
    OutboxRepository::move_to_dead_letter(db, due[0].1, "test")
        .await
        .unwrap();
    assert!(w.due().await.is_empty());
    // A person skips it, and the transfer is next, then the discharge.
    db.run(Stmt::new(
        "DELETE FROM outbox_dead_letters WHERE aggregate_key = $1",
        [format!("person:{}", w.person).into()],
    ))
    .await
    .unwrap();
    let due = types(w.due().await);
    assert_eq!(due.len(), 1, "{due:?}");
    assert_eq!(due[0].0, "EncounterTransferred");
    OutboxRepository::mark_published(db, due[0].1)
        .await
        .unwrap();
    let due = types(w.due().await);
    assert_eq!(due.len(), 1, "{due:?}");
    assert_eq!(due[0].0, "EncounterDischarged");
}
