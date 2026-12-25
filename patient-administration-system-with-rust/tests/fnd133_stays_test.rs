//! FND-133 to FND-137, FND-139, FND-142 and FND-143: a bed belongs to one admission, movements at one time keep their
//! order, a message sent late describes the visit or appointment as it was, and a time that was given is never dropped without a word.

use crate::common;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::Error;
use patient_administration_system::adt::When;
use patient_administration_system::api::fhir::fhir_router;
use patient_administration_system::api::rest::{AppState, router};
use patient_administration_system::db::repositories::admission::AdmissionRepository;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::bed::BedRepository;
use patient_administration_system::db::repositories::encounter::EncounterRepository;
use patient_administration_system::db::repositories::outbox::{
    DeadLetterRepository, OutboxRepository,
};
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt, Transact};
use patient_administration_system::hl7v2::{encode, mllp};
use patient_administration_system::models::Address;
use patient_administration_system::models::encounter::{EncounterClass, EncounterStatus};
use patient_administration_system::models::facility::{Bed, BedStatus, Facility, Room, Ward};
use patient_administration_system::streaming::{DomainEvent, EventPublisher, Hl7v2MllpPublisher};
use patient_administration_system::upstream::{Person, StubPersonClient};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;
use uuid::Uuid;

fn clerk() -> UserContext {
    UserContext::system()
}

/// To the second, so that what is written is what is read.
fn hours_ago(hours: i64) -> jiff::Timestamp {
    let t = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(hours);
    jiff::Timestamp::from_second(t.as_second()).unwrap()
}

/// A person the stub client knows, and the state that knows them.
async fn world() -> (AppState, Arc<StubPersonClient>, Uuid) {
    let people = Arc::new(StubPersonClient::new());
    let person = Uuid::new_v4();
    let mut data = serde_json::Map::new();
    data.insert(
        "name".into(),
        json!({ "given": ["Ada"], "family": "Lovelace" }),
    );
    people.insert(Person { id: person, data });
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(people.clone());
    (s, people, person)
}

/// A new ward with `n` free beds.
async fn ward(s: &AppState, n: usize) -> (Uuid, Vec<Uuid>) {
    let tag = Uuid::new_v4().simple().to_string();
    let facility = Facility::new("F".into(), format!("F{tag}"), Address::default());
    let ward = Ward::new(facility.id, "W".into(), format!("W{tag}"), 8);
    let room = Room::new(ward.id, "R".into(), format!("R{tag}"));
    for (uri, body) in [
        ("/api/facilities", json!(facility)),
        ("/api/wards", json!(ward)),
        ("/api/rooms", json!(room)),
    ] {
        let (status, said) = post(s, uri, &[JSON], body.to_string()).await;
        assert!(status.is_success(), "{said}");
    }
    let mut beds = Vec::new();
    for i in 0..n {
        let bed = Bed::new(room.id, format!("B{i}"), format!("B{i}{tag}"));
        let (status, said) = post(s, "/api/beds", &[JSON], json!(bed).to_string()).await;
        assert!(status.is_success(), "{said}");
        beds.push(bed.id);
    }
    (ward.id, beds)
}

const JSON: (&str, &str) = ("content-type", "application/json");

async fn post(
    s: &AppState,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> (StatusCode, Value) {
    let mut req = Request::post(uri);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let app = if uri.starts_with("/fhir") {
        fhir_router(s.clone())
    } else {
        router(s.clone())
    };
    let r = app.oneshot(req.body(body.into()).unwrap()).await.unwrap();
    let status = r.status();
    let bytes = to_bytes(r.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn status_of(s: &AppState, bed: Uuid) -> BedStatus {
    BedRepository::find_by_id(&s.db, bed)
        .await
        .unwrap()
        .unwrap()
        .status
}

async fn active_beds(s: &AppState, person: Uuid) -> Vec<Uuid> {
    s.db.all(Stmt::new(
        "SELECT ba.bed_id FROM bed_assignments ba JOIN encounters e ON e.id = ba.encounter_id \
         WHERE e.person_id = $1 AND ba.released_at IS NULL",
        [person.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|r| r.col("bed_id").unwrap())
    .collect()
}

/// FND-133, FR-262: the patient was admitted, made an outpatient and admitted again, twice, on one visit.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_earlier_admission_cannot_act_on_the_stay_that_followed_it() {
    let (s, _, person) = world().await;
    let (ward, beds) = ward(&s, 4).await;
    let first = s.adt.admit(person, beds[0], &clerk()).await.unwrap();
    let mut old = vec![first.admission.id];
    let visit = first.encounter.id;
    for bed in [beds[1], beds[2]] {
        let last = *old.last().unwrap();
        s.adt
            .change_to_outpatient(last, None, &clerk())
            .await
            .unwrap();
        let next = s
            .adt
            .change_to_inpatient(person, bed, None, &clerk())
            .await
            .unwrap();
        assert_eq!(next.encounter.id, visit);
        assert_eq!(next.bed_assignment.admission_id, next.admission.id);
        old.push(next.admission.id);
    }
    let current = old.pop().unwrap();

    // The ward shows the patient once, under the admission they have; and a message finds that one.
    let shown = s.resources.ward_overview(ward).await.unwrap();
    assert_eq!(shown.beds.len(), beds.len(), "{shown:?}");
    let line = shown.beds.iter().find(|b| b.bed_id == beds[2]).unwrap();
    assert_eq!(line.admission_id, Some(current));
    let open = AdmissionRepository::find_open_for_patient(&s.db, person)
        .await
        .unwrap();
    assert_eq!(open.map(|a| a.id), Some(current));

    for id in &old {
        for (what, body) in [
            ("transfer", json!({ "new_bed_id": beds[3] })),
            ("discharge", json!({})),
            ("change-to-outpatient", json!({})),
            ("cancel-admit", json!({})),
            ("cancel-discharge", json!({})),
            ("cancel-transfer", json!({})),
            ("leave-start", json!({})),
        ] {
            // The version just read, or any: neither makes it the right admission.
            let uri = format!("/api/admissions/{id}/{what}");
            let (status, said) = post(&s, &uri, &[JSON, ("if-match", "*")], body.to_string()).await;
            assert_eq!(status, StatusCode::CONFLICT, "{what}: {said}");
            assert!(said.to_string().contains(&current.to_string()), "{said}");
        }
        assert_eq!(active_beds(&s, person).await, [beds[2]]);
        assert_eq!(status_of(&s, beds[2]).await, BedStatus::Occupied);
    }
    s.adt.discharge(current, &clerk()).await.unwrap();
    assert!(active_beds(&s, person).await.is_empty());
    assert_eq!(status_of(&s, beds[2]).await, BedStatus::Cleaning);
    // Nor afterwards, when nobody is in the bed.
    let late = s.adt.discharge(old[0], &clerk()).await;
    assert!(matches!(late, Err(Error::Conflict(_))), "{late:?}");
}

/// FND-133, FND-135: what the migration makes of a visit from before it. Rolled back at the end.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_migration_gives_each_old_stay_its_admission_and_its_place() {
    let (s, _, _) = world().await;
    let (_, beds) = ward(&s, 3).await;
    let read = |file: &str| std::fs::read_to_string(format!("migrations/sql/{file}")).unwrap();
    let down = read("20261223000105_stays_in_beds.down.sql");
    let up = read("20261223000105_stays_in_beds.up.sql");
    // Admitted to A and moved to B at one minute; made an outpatient; admitted to A, moved to C. As the versions
    // before wrote it: a stay a little before its admission. Then a second visit whose stay has no admission.
    let [a, b, c] = beds[..] else { panic!() };
    let seed = format!(
        "INSERT INTO encounters (id, person_id, class, status, period_start, created_at, updated_at) \
           SELECT v, gen_random_uuid(), 'inpatient', 'in_progress', now(), now(), now() \
             FROM unnest(ARRAY['{v1}', '{v2}']::uuid[]) v; \
         INSERT INTO admissions (id, encounter_id, bed_id, admitted_at, created_at, updated_at) VALUES \
           ('{first}', '{v1}', '{a}', '2026-01-01 10:00:00.000200Z', now(), now()), \
           ('{second}', '{v1}', '{a}', '2026-01-03 10:00:00.000200Z', now(), now()); \
         INSERT INTO bed_assignments (id, encounter_id, bed_id, assigned_at, released_at, created_at, updated_at) VALUES \
           (gen_random_uuid(), '{v1}', '{c}', '2026-01-04 10:00Z', NULL, now(), now()), \
           (gen_random_uuid(), '{v1}', '{b}', '2026-01-01 10:00:00.0001Z', '2026-01-02 10:00Z', now(), now()), \
           (gen_random_uuid(), '{v1}', '{a}', '2026-01-01 10:00:00.0001Z', '2026-01-01 10:00:00.0001Z', now(), now()), \
           (gen_random_uuid(), '{v1}', '{a}', '2026-01-03 10:00:00.0001Z', '2026-01-04 10:00Z', now(), now()), \
           (gen_random_uuid(), '{v2}', '{b}', '2026-01-05 10:00Z', NULL, now(), now())",
        v1 = Uuid::new_v4(),
        v2 = Uuid::new_v4(),
        first = Uuid::from_u128(1),
        second = Uuid::from_u128(2),
    );
    let found = Arc::new(Mutex::new(Vec::<(Uuid, Option<Uuid>)>::new()));
    let out = found.clone();
    let r: Result<(), Error> =
        s.db.in_txn(|txn| {
            Box::pin(async move {
                for sql in [down, seed, up] {
                    txn.batch(&sql).await?;
                }
                let rows = txn
                    .all(Stmt::new(
                        "SELECT bed_id, admission_id FROM bed_assignments WHERE bed_id = ANY($1) ORDER BY seq",
                        [vec![a, b, c].into()],
                    ))
                    .await?;
                for row in rows {
                    let line = (row.col("bed_id")?, row.col("admission_id")?);
                    out.lock().unwrap().push(line);
                }
                Err(Error::validation("undo"))
            })
        })
        .await;
    assert!(
        matches!(r, Err(Error::Validation(ref m)) if m == "undo"),
        "{r:?}"
    );
    let (first, second) = (Some(Uuid::from_u128(1)), Some(Uuid::from_u128(2)));
    let expected = [(a, first), (b, first), (a, second), (c, second), (b, None)];
    assert_eq!(*found.lock().unwrap(), expected);
}

/// The bed in the latest event of this type about the person.
async fn bed_in_event(s: &AppState, person: Uuid, event: &str) -> String {
    s.db.one(Stmt::new(
        "SELECT payload->>'bed_id' AS bed FROM outbox_events WHERE event_type = $1 \
         AND payload->>'person_id' = $2::uuid::text ORDER BY at DESC LIMIT 1",
        [event.to_string().into(), person.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .col("bed")
    .unwrap()
}

/// FND-135, FR-281, FR-282: times entered to the minute are often the same.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn movements_at_one_time_are_undone_in_the_reverse_order() {
    let (s, _, person) = world().await;
    let (_, beds) = ward(&s, 3).await;
    let at = When::Entered(hours_ago(30));
    let stay = s
        .adt
        .admit_at(person, beds[0], at, &clerk())
        .await
        .unwrap()
        .admission
        .id;
    for bed in [beds[1], beds[2]] {
        s.adt.transfer_at(stay, bed, at, &clerk()).await.unwrap();
    }
    let early = s
        .adt
        .discharge_at(stay, When::Entered(hours_ago(31)), &clerk())
        .await;
    assert!(matches!(early, Err(Error::Validation(_))), "{early:?}");
    // At the moment they came, and now: each time it is the last bed they had.
    for left in [at, When::Now] {
        s.adt.discharge_at(stay, left, &clerk()).await.unwrap();
        assert_eq!(
            bed_in_event(&s, person, "EncounterDischarged").await,
            beds[2].to_string()
        );
        s.adt.cancel_discharge(stay, &clerk()).await.unwrap();
        assert_eq!(active_beds(&s, person).await, [beds[2]]);
        assert_eq!(
            bed_in_event(&s, person, "EncounterDischargeCancelled").await,
            beds[2].to_string()
        );
    }
    for (undone, back) in [(beds[2], beds[1]), (beds[1], beds[0])] {
        s.adt.cancel_transfer(stay, None, &clerk()).await.unwrap();
        assert_eq!(active_beds(&s, person).await, [back]);
        assert_eq!(status_of(&s, back).await, BedStatus::Occupied);
        assert_eq!(status_of(&s, undone).await, BedStatus::Cleaning);
    }
    let none_left = s.adt.cancel_transfer(stay, None, &clerk()).await;
    assert!(matches!(none_left, Err(Error::NotFound(_))));
}

/// A receiver that keeps every frame, and answers the `n`th with the `n`th of `codes`, then AA.
async fn receiver(codes: &'static [&'static str]) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        let mut codes = codes.iter();
        while let Ok((stream, _)) = listener.accept().await {
            let (mut r, mut w) = stream.into_split();
            if let Ok(Some(frame)) = mllp::read_frame(&mut r).await {
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&frame).into_owned());
                let code = codes.next().unwrap_or(&"AA");
                let ack = format!("MSH|^~\\&|X|Y|PAS|HOSP|20261116||ACK|1|P|2.5\rMSA|{code}|1\r");
                let _ = mllp::write_frame(&mut w, ack.as_bytes()).await;
                let _ = w.shutdown().await;
            }
        }
    });
    (addr, seen)
}

/// Every event about the person, oldest first, as the dispatcher gives it to a publisher.
async fn events(s: &AppState, person: Uuid) -> Vec<DomainEvent> {
    s.db.all(Stmt::new(
        "SELECT id, event_type, payload, at FROM outbox_events \
         WHERE payload->>'person_id' = $1::uuid::text ORDER BY at, id",
        [person.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|r| DomainEvent {
        id: r.col("id").unwrap(),
        event_type: r.col("event_type").unwrap(),
        payload: r.col("payload").unwrap(),
        at: r.col("at").unwrap(),
    })
    .collect()
}

/// The trigger, the class, PV1-44 and PV1-45 of a frame.
fn told(frame: &str) -> [String; 4] {
    let field = |segment: &str, n: usize| {
        let line = frame.split('\r').find(|l| l.starts_with(segment)).unwrap();
        line.split('|').nth(n).unwrap_or("").to_string()
    };
    let kind = field("MSH", 8);
    let trigger = kind.split('^').nth(1).unwrap().to_string();
    [trigger, field("PV1", 2), field("PV1", 44), field("PV1", 45)]
}

/// FND-134, FR-269, NFR-32: the receiver was down for the whole stay.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_sent_late_describes_the_visit_as_it_was() {
    let (s, people, person) = world().await;
    let (_, beds) = ward(&s, 2).await;
    let (came, left) = (hours_ago(9), hours_ago(2));
    let stay = s
        .adt
        .admit_at(person, beds[0], When::Entered(came), &clerk())
        .await
        .unwrap()
        .admission
        .id;
    s.adt
        .discharge_at(stay, When::Entered(left), &clerk())
        .await
        .unwrap();
    s.adt.cancel_discharge(stay, &clerk()).await.unwrap();
    s.adt
        .change_to_outpatient(stay, None, &clerk())
        .await
        .unwrap();

    // The discharge is refused for now the first time, and sent again.
    let (addr, seen) = receiver(&["AA", "AE"]).await;
    let publisher = Hl7v2MllpPublisher::new(s.db.clone(), addr, "PAS", "EMR")
        .with_person_client(people.clone());
    let queued = events(&s, person).await;
    assert_eq!(queued.len(), 4, "{queued:?}");
    for event in &queued {
        // What a webhook receives says no more than before.
        assert!(!event.payload.to_string().contains("period"), "{event:?}");
        if publisher.publish(event.clone()).await.is_err() {
            publisher.publish(event.clone()).await.unwrap();
        }
    }
    let (start, end) = (encode::fmt_ts(came), encode::fmt_ts(left));
    let line = |trigger: &str, class: &str, end: &str| {
        [trigger.into(), class.into(), start.clone(), end.to_string()]
    };
    let sent: Vec<_> = seen.lock().unwrap().iter().map(|f| told(f)).collect();
    assert_eq!(
        sent,
        [
            line("A01", "I", ""),
            line("A03", "I", &end),
            line("A03", "I", &end),
            line("A13", "I", ""),
            line("A07", "O", ""),
        ]
    );

    // It is kept in the dead-letter list and on replay.
    let again = given_up_and_replayed(&s, &queued[1]).await;
    publisher.publish(again.clone()).await.unwrap();
    assert_eq!(told(seen.lock().unwrap().last().unwrap())[3], end);
    // Once it is delivered, the copy is not kept.
    assert!(has_copy(&s, again.id).await);
    OutboxRepository::mark_published(&s.db, again.id)
        .await
        .unwrap();
    assert!(!has_copy(&s, again.id).await);

    // An event queued before the state was kept: as the visit is now, and an end only in a discharge.
    s.adt.discharge(stay, &clerk()).await.unwrap();
    for (event, ends) in [(&queued[0], false), (&queued[1], true)] {
        let mut old = event.clone();
        old.id = Uuid::new_v4();
        publisher.publish(old).await.unwrap();
        let [_, _, _, end] = told(seen.lock().unwrap().last().unwrap());
        assert_eq!(!end.is_empty(), ends, "{end}");
    }
}

/// FND-143, FR-269: they had left the bed before the discharge that is undone.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn undoing_an_outpatients_discharge_gives_no_bed() {
    let (s, _, person) = world().await;
    let (_, beds) = ward(&s, 2).await;
    let first = s.adt.admit(person, beds[0], &clerk()).await.unwrap();
    let (stay, visit) = (first.admission.id, first.encounter.id);
    s.adt
        .change_to_outpatient(stay, None, &clerk())
        .await
        .unwrap();
    s.adt.discharge(stay, &clerk()).await.unwrap();
    // Someone else has the bed since, which is nothing to do with them.
    BedRepository::set_status_unchecked(&s.db, beds[0], BedStatus::Available)
        .await
        .unwrap();
    let other = Uuid::new_v4();
    s.adt.admit(other, beds[0], &clerk()).await.unwrap();

    s.adt.cancel_discharge(stay, &clerk()).await.unwrap();
    assert!(active_beds(&s, person).await.is_empty());
    assert_eq!(active_beds(&s, other).await, [beds[0]]);
    let seen = EncounterRepository::find_by_id(&s.db, visit)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.class, EncounterClass::Outpatient);
    assert_eq!(seen.status, EncounterStatus::InProgress);
    assert_eq!(seen.period_end, None);
    let queued = events(&s, person).await;
    let undone = queued.last().unwrap();
    assert_eq!(undone.event_type, "EncounterDischargeCancelled");
    assert_eq!(undone.payload["bed_id"], Value::Null);
    let twice = s.adt.cancel_discharge(stay, &clerk()).await;
    assert!(matches!(twice, Err(Error::NotFound(_))), "{twice:?}");

    // The visit goes on: they can be admitted from it, and then a discharge that is undone gives the bed back.
    let again = s
        .adt
        .change_to_inpatient(person, beds[1], None, &clerk())
        .await
        .unwrap();
    assert_eq!(again.encounter.id, visit);
    s.adt.discharge(again.admission.id, &clerk()).await.unwrap();
    s.adt
        .cancel_discharge(again.admission.id, &clerk())
        .await
        .unwrap();
    assert_eq!(active_beds(&s, person).await, [beds[1]]);
}

/// One message about a visit another system books, and the id this service gave the visit.
async fn schedule(s: &AppState, path: &str, trigger: &str, tag: &str, sch: &str) -> String {
    let body = format!(
        "MSH|^~\\&|EMR|CLINIC|PAS|HOSP|20261116120000||SIU^{trigger}|{}|P|2.5\rSCH|P-{tag}|{sch}\r\
         PID|1||M{tag}^^^HOSP^MR||Lovelace^Ada||19900115|F\r",
        Uuid::new_v4().simple()
    );
    let request = Request::post(format!("/api/hl7/v2/{path}"))
        .header("content-type", "application/hl7-v2")
        .body(Body::from(body))
        .unwrap();
    let r = router(s.clone()).oneshot(request).await.unwrap();
    let ack = to_bytes(r.into_body(), 1 << 20).await.unwrap();
    let ack = String::from_utf8(ack.to_vec()).unwrap();
    assert!(ack.contains("MSA|AA"), "{trigger}: {ack}");
    ack
}

/// The trigger, the reason (SCH-7), the start and end (SCH-11) and the status (SCH-25) of a frame.
fn planned(frame: &str) -> [String; 4] {
    let field = |segment: &str, n: usize| {
        let line = frame.split('\r').find(|l| l.starts_with(segment)).unwrap();
        line.split('|').nth(n).unwrap_or("").to_string()
    };
    let trigger = field("MSH", 8).split('^').nth(1).unwrap().to_string();
    [trigger, field("SCH", 7), field("SCH", 11), field("SCH", 25)]
}

/// FND-142, FR-264, NFR-32: the receiver was down while the visit was booked, moved, changed and cancelled.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_sent_late_describes_the_appointment_as_it_was() {
    let (s, people, _) = world().await;
    let tag = Uuid::new_v4().simple().to_string()[..12].to_string();
    let (first, moved) = (hours_ago(-240), hours_ago(-300));
    let sch = |reason: &str, start: jiff::Timestamp| {
        format!("|||||{reason}||30|min|^^^{}", encode::fmt_ts(start))
    };
    let ack = schedule(&s, "schedule-book", "S12", &tag, &sch("first", first)).await;
    let id: Uuid = ack.split("filler=").nth(1).unwrap()[..36].parse().unwrap();
    schedule(&s, "schedule-reschedule", "S13", &tag, &sch("", moved)).await;
    // They are given a clinician before the change.
    let worker = Uuid::new_v4();
    s.db.run(Stmt::new(
        "UPDATE appointments SET worker_id = $2 WHERE id = $1",
        [id.into(), worker.into()],
    ))
    .await
    .unwrap();
    schedule(&s, "schedule-modify", "S14", &tag, "|||||second").await;
    schedule(&s, "schedule-cancel", "S15", &tag, "").await;

    let queued: Vec<DomainEvent> =
        s.db.all(Stmt::new(
            "SELECT id, event_type, payload, at FROM outbox_events \
             WHERE payload->>'appointment_id' = $1::uuid::text ORDER BY at, id",
            [id.into()],
        ))
        .await
        .unwrap()
        .iter()
        .map(|r| DomainEvent {
            id: r.col("id").unwrap(),
            event_type: r.col("event_type").unwrap(),
            payload: r.col("payload").unwrap(),
            at: r.col("at").unwrap(),
        })
        .collect();
    assert_eq!(queued.len(), 4, "{queued:?}");
    // The booking is refused for now the first time, and sent again.
    let (addr, seen) = receiver(&["AE"]).await;
    let publisher = Hl7v2MllpPublisher::new(s.db.clone(), addr, "PAS", "EMR")
        .with_person_client(people.clone());
    for event in &queued {
        // What a webhook receives says no more than before.
        let payload = event.payload.to_string();
        assert!(!payload.contains("first") && !payload.contains("second"));
        if publisher.publish(event.clone()).await.is_err() {
            publisher.publish(event.clone()).await.unwrap();
        }
    }
    let line = |trigger: &str, reason: &str, start: jiff::Timestamp, status: &str| {
        let end = start + jiff::SignedDuration::from_mins(30);
        let time = format!("^^^{}^{}", encode::fmt_ts(start), encode::fmt_ts(end));
        [trigger.into(), reason.into(), time, status.to_string()]
    };
    let sent: Vec<_> = seen.lock().unwrap().iter().map(|f| planned(f)).collect();
    assert_eq!(
        sent,
        [
            line("S12", "first", first, "Booked"),
            line("S12", "first", first, "Booked"),
            line("S13", "first", moved, "Booked"),
            line("S14", "second", moved, "Booked"),
            line("S15", "second", moved, "Cancelled"),
        ]
    );

    let named: Vec<bool> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|f| f.contains(&worker.to_string()))
        .collect();
    assert_eq!(named, [false, false, false, true, true]);

    // The booking is given up on, and replayed after the cancellation.
    let again = given_up_and_replayed(&s, &queued[0]).await;
    publisher.publish(again.clone()).await.unwrap();
    let last = planned(seen.lock().unwrap().last().unwrap());
    assert_eq!(last, line("S12", "first", first, "Booked"));

    // An event queued before this was kept: as the visit is now, with a status that fits the message.
    for (event_type, status) in [
        ("AppointmentBooked", "Booked"),
        ("AppointmentModified", "Booked"),
        ("AppointmentCancelled", "Cancelled"),
        ("AppointmentNoShow", "NoShow"),
    ] {
        let old = DomainEvent::new(event_type, json!({ "appointment_id": id }));
        publisher.publish(old).await.unwrap();
        let sent = planned(seen.lock().unwrap().last().unwrap());
        assert_eq!(sent[3], status, "{event_type}");
    }
    // Once it is delivered, the copy is not kept.
    assert!(has_copy(&s, again.id).await);
    OutboxRepository::mark_published(&s.db, again.id)
        .await
        .unwrap();
    assert!(!has_copy(&s, again.id).await);
}

/// The event after it went to the dead letters and was replayed from there, under its new id.
async fn given_up_and_replayed(s: &AppState, event: &DomainEvent) -> DomainEvent {
    OutboxRepository::move_to_dead_letter(&s.db, event.id, "test")
        .await
        .unwrap();
    let held: Uuid =
        s.db.one(Stmt::new(
            "SELECT id FROM outbox_dead_letters WHERE original_id = $1",
            [event.id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("id")
        .unwrap();
    let mut again = event.clone();
    again.id = DeadLetterRepository::replay(&s.db, held).await.unwrap();
    again
}

/// Whether an event still holds a copy of the visit or the appointment it is about.
async fn has_copy(s: &AppState, event: Uuid) -> bool {
    s.db.one(Stmt::new(
        "SELECT encounter_state IS NOT NULL OR appointment_state IS NOT NULL AS held FROM outbox_events WHERE id = $1",
        [event.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .col("held")
    .unwrap()
}

/// FND-136, FR-282: the time is in a body that the request does not say is JSON.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_discharge_whose_body_has_no_media_type_is_refused() {
    let (s, _, person) = world().await;
    let (_, beds) = ward(&s, 1).await;
    let stay = s.adt.admit(person, beds[0], &clerk()).await.unwrap();
    let id = stay.admission.id;
    let version = stay.admission.updated_at;
    let uri = format!("/api/admissions/{id}/discharge");
    let any = ("if-match", "*");
    let given = |at| json!({ "discharged_at": at }).to_string();
    for (headers, body, expected) in [
        (vec![any], given(hours_ago(-2)), 415),
        (vec![any], given(jiff::Timestamp::now()), 415),
        (vec![any], "{".to_string(), 415),
        (
            vec![any, ("content-type", "text/plain")],
            given(hours_ago(-2)),
            415,
        ),
        (vec![any, JSON], given(hours_ago(-2)), 400),
        (vec![any, JSON], "{".to_string(), 400),
    ] {
        let (status, said) = post(&s, &uri, &headers, body.clone()).await;
        assert_eq!(status.as_u16(), expected, "{headers:?} {body}: {said}");
    }
    let kept = AdmissionRepository::find_by_id(&s.db, id)
        .await
        .unwrap()
        .unwrap();
    assert!((kept.updated_at.as_microsecond() - version.as_microsecond()).abs() <= 1);
    assert_eq!(active_beds(&s, person).await, [beds[0]]);
    let queued = events(&s, person).await;
    assert_eq!(queued.len(), 1, "only the admission: {queued:?}");
    // No body at all is still a discharge now.
    let (status, said) = post(&s, &uri, &[any], Body::empty()).await;
    assert!(status.is_success(), "{said}");
    assert!(active_beds(&s, person).await.is_empty());
}

/// FND-137, FR-203, FR-282.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_actual_period_that_is_not_an_object_is_refused() {
    let (s, _, _) = world().await;
    let admission = |bed: Uuid, period: Option<Value>| {
        let mut entry = json!({
            "resource": {
                "resourceType": "Encounter", "status": "in-progress",
                "class": [{ "coding": [{ "code": "IMP" }] }],
                "subject": { "reference": format!("Patient/{}", Uuid::new_v4()) },
                "location": [{ "location": { "reference": format!("Location/{bed}") } }],
            },
            "request": { "method": "POST", "url": "Encounter" },
        });
        if let Some(period) = period {
            entry["resource"]["actualPeriod"] = period;
        }
        entry
    };
    let day = json!({ "start": "2020-12-01T08:00:00Z", "end": "2020-12-01T10:00:00Z" });
    for period in [json!([day]), json!("2020-12-01"), json!(null), json!(7)] {
        let (_, beds) = ward(&s, 2).await;
        let entries = [
            admission(beds[0], None),
            admission(beds[1], Some(period.clone())),
        ];
        let bundle = |kind| json!({ "resourceType": "Bundle", "type": kind, "entry": entries });
        // A transaction undoes the good entry; a batch keeps it.
        let (status, said) = post(&s, "/fhir", &[JSON], bundle("transaction").to_string()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{period}: {said}");
        assert_eq!(said["resourceType"], "OperationOutcome");
        assert!(said.to_string().contains("actualPeriod"), "{said}");
        assert_eq!(status_of(&s, beds[0]).await, BedStatus::Available);
        let (status, said) = post(&s, "/fhir", &[JSON], bundle("batch").to_string()).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let of = |i: usize| said["entry"][i]["response"]["status"].to_string();
        assert!(of(0).contains("201") && of(1).contains("400"), "{said}");
        assert_eq!(status_of(&s, beds[0]).await, BedStatus::Occupied);
        assert_eq!(status_of(&s, beds[1]).await, BedStatus::Available);
    }
}

/// FND-139, FR-281: the later of when the patient last left a bed and when anyone last left this one.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_last_release_is_the_patients_or_the_beds() {
    let (s, _, person) = world().await;
    let (_, beds) = ward(&s, 3).await;
    let last = async |person: Uuid, bed: Uuid| {
        AdmissionRepository::last_left(&s.db, person, bed)
            .await
            .unwrap()
    };
    let stay = async |person: Uuid, bed: Uuid, came: i64, left: i64| {
        let at = |h| When::Entered(hours_ago(h));
        let adm = s.adt.admit_at(person, bed, at(came), &clerk()).await;
        let id = adm.unwrap().admission.id;
        s.adt
            .discharge_at(id, at(left), &clerk())
            .await
            .unwrap()
            .discharged_at
    };
    assert_eq!(last(person, beds[0]).await, None);
    let theirs = stay(person, beds[0], 90, 80).await;
    let other = Uuid::new_v4();
    assert_eq!(last(person, beds[1]).await, Some(theirs), "the patient");
    assert_eq!(last(other, beds[0]).await, Some(theirs), "the bed");
    let bed_later = stay(other, beds[1], 70, 60).await;
    assert_eq!(last(person, beds[1]).await, Some(bed_later));
    assert_eq!(last(person, beds[2]).await, Some(theirs));
    BedRepository::set_status_unchecked(&s.db, beds[0], BedStatus::Available)
        .await
        .unwrap();
    let returned = stay(person, beds[0], 50, 40).await;
    assert_eq!(last(person, beds[0]).await, Some(returned), "the same bed");
    assert_eq!(last(person, beds[1]).await, Some(returned));
    // A bed they are still in has not been left.
    BedRepository::set_status_unchecked(&s.db, beds[2], BedStatus::Available)
        .await
        .unwrap();
    let now = s.adt.admit(other, beds[2], &clerk()).await.unwrap();
    assert_eq!(last(Uuid::new_v4(), beds[2]).await, None);
    let seen = EncounterRepository::find_by_id(&s.db, now.encounter.id).await;
    assert_eq!(seen.unwrap().unwrap().period_end, None);
}
