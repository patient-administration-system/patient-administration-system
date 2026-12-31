//! FND-3, FND-4, FND-5 and FND-26 (FR-262, FR-263, FR-266, FR-269): one open admission for each patient, a bed found by
//! ward, room and bed, a bed whose state never blocks a discharge, and an encounter that has an end.

use crate::common;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use patient_administration_system::Error;
use patient_administration_system::api::fhir::fhir_router;
use patient_administration_system::api::rest::{AppState, router};
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::bed::BedRepository;
use patient_administration_system::db::repositories::encounter::EncounterRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Pool, Stmt, Transact};
use patient_administration_system::hl7v2::{encode, mllp};
use patient_administration_system::models::encounter::{
    Encounter, EncounterClass, EncounterStatus,
};
use patient_administration_system::models::facility::{Bed, BedStatus};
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

async fn state() -> AppState {
    common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(StubPersonClient::new()))
}

struct Place {
    facility: String,
    ward: String,
    room: String,
    bed: Uuid,
}

/// A new facility, ward and room with one available bed that has this code.
async fn place(db: &Pool, bed_code: &str) -> Place {
    let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
    let (f, w, r, b) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let p = Place {
        facility: format!("F{tag}"),
        ward: format!("W{tag}"),
        room: format!("R{tag}"),
        bed: b,
    };
    for stmt in [
        Stmt::new(
            "INSERT INTO facilities (id, name, code, address, active, created_at, updated_at) VALUES ($1,$2,$2,'{}'::jsonb,true,now(),now())",
            [f.into(), p.facility.clone().into()],
        ),
        Stmt::new(
            "INSERT INTO wards (id, facility_id, name, code, capacity, active, created_at, updated_at) VALUES ($1,$2,$3,$3,2,true,now(),now())",
            [w.into(), f.into(), p.ward.clone().into()],
        ),
        Stmt::new(
            "INSERT INTO rooms (id, ward_id, name, code, active, created_at, updated_at) VALUES ($1,$2,'r',$3,true,now(),now())",
            [r.into(), w.into(), p.room.clone().into()],
        ),
        Stmt::new(
            "INSERT INTO beds (id, room_id, name, code, status, created_at, updated_at) VALUES ($1,$2,'b',$3,'available',now(),now())",
            [b.into(), r.into(), bed_code.to_string().into()],
        ),
    ] {
        db.run(stmt).await.unwrap();
    }
    p
}

async fn any_bed(s: &AppState) -> Uuid {
    place(&s.db, &Uuid::new_v4().simple().to_string()).await.bed
}

async fn bed(s: &AppState, id: Uuid) -> Bed {
    BedRepository::find_by_id(&s.db, id).await.unwrap().unwrap()
}

async fn count(s: &AppState, sql: &str, id: Uuid) -> i64 {
    s.db.one(Stmt::new(sql, [id.into()]))
        .await
        .unwrap()
        .unwrap()
        .col("n")
        .unwrap()
}

const ACTIVE_BEDS: &str = "SELECT count(*) AS n FROM bed_assignments ba JOIN encounters e ON e.id = ba.encounter_id \
    WHERE e.person_id = $1 AND ba.released_at IS NULL";

async fn encounter_of(s: &AppState, admission: Uuid) -> Encounter {
    let row =
        s.db.one(Stmt::new(
            "SELECT encounter_id FROM admissions WHERE id = $1",
            [admission.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    EncounterRepository::find_by_id(&s.db, row.col("encounter_id").unwrap())
        .await
        .unwrap()
        .unwrap()
}

async fn hl7(s: &AppState, path: &str, event: &str, mrn: &str, location: &str) -> String {
    let body = format!(
        "MSH|^~\\&|EMR|WARDS|PAS|HOSP|20261116120000||{event}|{}|P|2.5\r\
         PID|1||{mrn}^^^HOSP^MR||Lovelace^Ada||19900115|F\rPV1|1|I|{location}\r",
        Uuid::new_v4().simple()
    );
    let r = router(s.clone())
        .oneshot(
            Request::post(format!("/api/hl7/v2/{path}"))
                .header("content-type", "application/hl7-v2")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    String::from_utf8(to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
}

async fn call(s: &AppState, fhir: bool, req: Request<Body>) -> (StatusCode, Value) {
    let app = if fhir {
        fhir_router(s.clone())
    } else {
        router(s.clone())
    };
    let r = app.oneshot(req).await.unwrap();
    let status = r.status();
    let bytes = to_bytes(r.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// `PUT /api/beds/{id}/status`, with the version just read.
async fn set_status(s: &AppState, id: Uuid, status: &str) -> (StatusCode, Value) {
    let seen = bed(s, id).await.updated_at;
    let req = Request::builder()
        .method(Method::PUT)
        .uri(format!("/api/beds/{id}/status"))
        .header("content-type", "application/json")
        .header("if-match", format!("\"{seen}\""))
        .body(Body::from(json!({ "status": status }).to_string()))
        .unwrap();
    let (status, body) = call(s, false, req).await;
    (status, body.get("data").cloned().unwrap_or(body))
}

fn refused_as_admitted<T: std::fmt::Debug>(r: Result<T, Error>) {
    match r {
        Err(Error::Conflict(m)) => assert!(m.contains("already admitted"), "{m}"),
        other => panic!("expected a conflict, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_patient_cannot_be_admitted_twice_by_rest_hl7_or_fhir() {
    let s = state().await;
    // REST: the second is a 409 that names the open admission, and nothing is written.
    let person = Uuid::new_v4();
    let (b1, b2) = (any_bed(&s).await, any_bed(&s).await);
    let admit = |bed: Uuid| {
        Request::post("/api/admissions")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "person_id": person, "bed_id": bed }).to_string(),
            ))
            .unwrap()
    };
    let (first, body) = call(&s, false, admit(b1)).await;
    assert!(first.is_success(), "{first} {body}");
    let (second, body) = call(&s, false, admit(b2)).await;
    assert_eq!(second, StatusCode::CONFLICT, "{body}");
    assert_eq!(count(&s, ACTIVE_BEDS, person).await, 1);
    assert_eq!(bed(&s, b2).await.status, BedStatus::Available);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) AS n FROM encounters WHERE person_id = $1",
            person
        )
        .await,
        1
    );

    // FHIR.
    let entry = json!({ "resourceType": "Bundle", "type": "transaction", "entry": [{
        "resource": {
            "resourceType": "Encounter", "status": "in-progress",
            "class": [{ "coding": [{ "code": "IMP" }] }],
            "subject": { "reference": format!("Patient/{person}") },
            "location": [{ "location": { "reference": format!("Location/{b2}") } }],
        },
        "request": { "method": "POST", "url": "Encounter" },
    }]});
    let req = Request::post("/fhir")
        .header("content-type", "application/fhir+json")
        .body(Body::from(entry.to_string()))
        .unwrap();
    let (status, body) = call(&s, true, req).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(count(&s, ACTIVE_BEDS, person).await, 1);

    // HL7 v2: a second A01 with its own control id.
    let mrn = format!("M{}", Uuid::new_v4().simple());
    let (c1, c2) = (
        Uuid::new_v4().simple().to_string(),
        Uuid::new_v4().simple().to_string(),
    );
    place(&s.db, &c1).await;
    let free = place(&s.db, &c2).await.bed;
    let a = hl7(&s, "admit", "ADT^A01", &mrn, &format!("^^{c1}")).await;
    assert!(a.contains("MSA|AA"), "{a}");
    let a = hl7(&s, "admit", "ADT^A01", &mrn, &format!("^^{c2}")).await;
    assert!(
        a.contains("MSA|AE") && a.contains("already admitted"),
        "{a}"
    );
    assert_eq!(bed(&s, free).await.status, BedStatus::Available);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn two_admissions_of_one_patient_at_the_same_moment_give_one_admission() {
    let s = state().await;
    for _ in 0..10 {
        let person = Uuid::new_v4();
        let (b1, b2) = (any_bed(&s).await, any_bed(&s).await);
        let ctx = clerk();
        let (x, y) = tokio::join!(s.adt.admit(person, b1, &ctx), s.adt.admit(person, b2, &ctx));
        assert!(x.is_ok() ^ y.is_ok(), "{x:?} {y:?}");
        refused_as_admitted(if x.is_err() { x } else { y });
        assert_eq!(count(&s, ACTIVE_BEDS, person).await, 1);
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn promotion_and_cancelling_a_discharge_do_not_give_a_second_bed() {
    let s = state().await;
    let person = Uuid::new_v4();
    let (b1, b2, b3) = (any_bed(&s).await, any_bed(&s).await, any_bed(&s).await);
    let old = s
        .adt
        .admit(person, b1, &clerk())
        .await
        .unwrap()
        .admission
        .id;
    s.adt.discharge(old, &clerk()).await.unwrap();
    s.adt.admit(person, b2, &clerk()).await.unwrap();
    // A13 for the earlier stay, while they are admitted again.
    refused_as_admitted(s.adt.cancel_discharge(old, &clerk()).await);
    // A06 with an outpatient visit open at the same time.
    let mut visit = Encounter::new(person, EncounterClass::Outpatient);
    visit.status = EncounterStatus::Arrived;
    EncounterRepository::create(&s.db, &visit).await.unwrap();
    refused_as_admitted(s.adt.change_to_inpatient(person, b3, None, &clerk()).await);
    assert_eq!(count(&s, ACTIVE_BEDS, person).await, 1);
    assert_eq!(bed(&s, b1).await.status, BedStatus::Cleaning);
    assert_eq!(bed(&s, b3).await.status, BedStatus::Available);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_database_refuses_a_second_active_bed_and_the_migration_names_old_duplicates() {
    let s = state().await;
    let (b1, b2) = (any_bed(&s).await, any_bed(&s).await);
    let enc = s
        .adt
        .admit(Uuid::new_v4(), b1, &clerk())
        .await
        .unwrap()
        .encounter
        .id;
    const ADD: &str = "WITH a AS (INSERT INTO admissions (id, encounter_id, bed_id, admitted_at, created_at, updated_at) \
          VALUES (gen_random_uuid(), $1, $2, now(), now(), now()) RETURNING id) \
        INSERT INTO bed_assignments (id, admission_id, encounter_id, bed_id, assigned_at, created_at, updated_at) \
        SELECT gen_random_uuid(), a.id, $1, $2, now(), now(), now() FROM a";
    // Another patient's encounter: a real one, so that only the bed is in the way.
    let other = Uuid::new_v4();
    s.db.run(Stmt::new(
        "INSERT INTO encounters (id, person_id, class, status, period_start, created_at, updated_at) \
         VALUES ($1, gen_random_uuid(), 'inpatient', 'in_progress', now(), now(), now())",
        [other.into()],
    ))
    .await
    .unwrap();
    for (e, b) in [(enc, b2), (other, b1)] {
        assert!(
            s.db.run(Stmt::new(ADD, [e.into(), b.into()]))
                .await
                .is_err()
        );
    }
    // The check at the head of the migration, on a database from before it. Rolled back at the end.
    let up = include_str!("../migrations/sql/20261223000091_one_admission_per_bed.up.sql");
    let check = &up[..up.find("DROP INDEX").unwrap()];
    let r: Result<(), Error> =
        s.db.in_txn(|txn| {
            Box::pin(async move {
                txn.run(Stmt::text(
                    "DROP INDEX ux_bed_assignments_active_bed".to_string(),
                ))
                .await?;
                txn.run(Stmt::new(ADD, [other.into(), b1.into()])).await?;
                txn.run(Stmt::text(check.to_string())).await?;
                Ok(())
            })
        })
        .await;
    let e = format!("{:?}", r.expect_err("the migration went ahead"));
    assert!(e.contains("put right by the ward"), "{e}");
    assert!(e.contains(&b1.to_string()), "{e}");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_bed_in_a_message_is_found_by_every_part_it_gives() {
    let s = state().await;
    let code = format!("1{}", Uuid::new_v4().simple());
    let one = place(&s.db, &code).await;
    let two = place(&s.db, &code).await;
    let mrn = || format!("M{}", Uuid::new_v4().simple());

    // The bed code alone fits both: refused, and neither bed changes.
    let a = hl7(&s, "admit", "ADT^A01", &mrn(), &format!("^^{code}")).await;
    assert!(
        a.contains("MSA|AE") && a.contains("more than one bed"),
        "{a}"
    );
    // The ward of one with the room of the other fits neither.
    let a = hl7(
        &s,
        "admit",
        "ADT^A01",
        &mrn(),
        &format!("{}^{}^{code}", one.ward, two.room),
    )
    .await;
    assert!(a.contains("MSA|AE") && a.contains("not found"), "{a}");
    let a = hl7(
        &s,
        "admit",
        "ADT^A01",
        &mrn(),
        &format!("{}^{}^{code}^{}", one.ward, one.room, two.facility),
    )
    .await;
    assert!(a.contains("MSA|AE") && a.contains("not found"), "{a}");
    for p in [&one, &two] {
        assert_eq!(bed(&s, p.bed).await.status, BedStatus::Available);
    }

    // Each named by ward and bed is the right one, and an A02 moves to the named ward.
    let ada = mrn();
    let a = hl7(
        &s,
        "admit",
        "ADT^A01",
        &ada,
        &format!("{}^^{code}", two.ward),
    )
    .await;
    assert!(a.contains("MSA|AA"), "{a}");
    assert_eq!(bed(&s, two.bed).await.status, BedStatus::Occupied);
    assert_eq!(bed(&s, one.bed).await.status, BedStatus::Available);
    let a = hl7(
        &s,
        "transfer",
        "ADT^A02",
        &ada,
        &format!("{}^{}^{code}^{}", one.ward, one.room, one.facility),
    )
    .await;
    assert!(a.contains("MSA|AA"), "{a}");
    assert_eq!(bed(&s, one.bed).await.status, BedStatus::Occupied);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_master_file_changes_the_bed_on_the_ward_it_names() {
    let s = state().await;
    let code = format!("1{}", Uuid::new_v4().simple());
    let one = place(&s.db, &code).await;
    let two = place(&s.db, &code).await;
    let send = |event: &'static str, loc: String| {
        let s = s.clone();
        async move {
            let body = format!(
                "MSH|^~\\&|EMR|WARDS|PAS|HOSP|20261116120000||MFN^M05|{}|P|2.5\rMFI|LOC||UPD|||NE\r\
                 MFE|{event}|1|20261116|{loc}\rLOC|{loc}|Window bed\r",
                Uuid::new_v4().simple()
            );
            let r = router(s)
                .oneshot(
                    Request::post("/api/hl7/v2/mfn-location")
                        .header("content-type", "application/hl7-v2")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            String::from_utf8(to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
        }
    };
    let a = send("MUP", format!("^^{code}")).await;
    assert!(a.contains("MSA|AE"), "{a}");
    // A contradictory facility must never be ignored, even for an otherwise unique match.
    for action in ["MUP", "MDL"] {
        let a = send(
            action,
            format!("{}^{}^{code}^{}", two.ward, two.room, one.facility),
        )
        .await;
        assert!(a.contains("MSA|AE"), "{action}: {a}");
    }
    let unchanged = bed(&s, two.bed).await;
    assert_eq!(unchanged.name, "b");
    assert_eq!(unchanged.status, BedStatus::Available);
    // The facility alone can disambiguate a repeated bed code.
    let a = send("MUP", format!("^^{code}^{}&1.2.3&ISO", two.facility)).await;
    assert!(a.contains("MSA|AA"), "{a}");
    assert_eq!(bed(&s, one.bed).await.name, "b");
    assert_eq!(bed(&s, two.bed).await.name, "Window bed");
    // The same code may be added on another ward's room, but not twice in one room.
    let a = send("MAD", format!("{}^{}^{code}", two.ward, two.room)).await;
    assert!(a.contains("MSA|AE"), "{a}");
    let third = place(&s.db, &Uuid::new_v4().simple().to_string()).await;
    let a = send(
        "MAD",
        format!("{}^{}^{code}^{}", third.ward, third.room, two.facility),
    )
    .await;
    assert!(a.contains("MSA|AE"), "{a}");
    let a = send(
        "MAD",
        format!("{}^{}^{code}^{}", third.ward, third.room, third.facility),
    )
    .await;
    assert!(a.contains("MSA|AA"), "{a}");
    // Taking an occupied bed out by message waits for the patient too.
    let adm = s
        .adt
        .admit(Uuid::new_v4(), one.bed, &clerk())
        .await
        .unwrap()
        .admission
        .id;
    let a = send("MDL", format!("{}^{}^{code}", one.ward, one.room)).await;
    assert!(a.contains("MSA|AA"), "{a}");
    let b = bed(&s, one.bed).await;
    assert_eq!((b.status, b.closure_pending), (BedStatus::Occupied, true));
    s.adt.discharge(adm, &clerk()).await.unwrap();
    assert_eq!(bed(&s, one.bed).await.status, BedStatus::OutOfService);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn closing_an_occupied_bed_waits_for_the_patient_to_leave() {
    let s = state().await;
    let b = any_bed(&s).await;
    let adm = s
        .adt
        .admit(Uuid::new_v4(), b, &clerk())
        .await
        .unwrap()
        .admission
        .id;
    // Staff cannot call the bed clean, or free, while someone is in it.
    for status in ["cleaning", "available", "reserved", "occupied"] {
        let (code, body) = set_status(&s, b, status).await;
        assert_eq!(code, StatusCode::CONFLICT, "{status}: {body}");
    }
    let (code, body) = set_status(&s, b, "out_of_service").await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(
        (&body["status"], &body["closure_pending"]),
        (&json!("occupied"), &json!(true))
    );
    let retired = "SELECT count(*) AS n FROM outbox_events WHERE event_type = 'BedRetired' AND payload->>'bed_id' = $1::uuid::text";
    assert_eq!(count(&s, retired, b).await, 0, "announced too early");
    // Taken back, then asked for again.
    let (_, body) = set_status(&s, b, "occupied").await;
    assert_eq!(body["closure_pending"], json!(false));
    set_status(&s, b, "out_of_service").await;

    s.adt.discharge(adm, &clerk()).await.expect("discharged");
    let after = bed(&s, b).await;
    assert_eq!(
        (after.status, after.closure_pending),
        (BedStatus::OutOfService, false)
    );
    assert_eq!(count(&s, retired, b).await, 1);
    assert_eq!(
        count(&s, "SELECT count(*) AS n FROM audit_log WHERE entity_id = $1 AND action = 'closed_when_vacated'", b).await,
        1
    );
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn no_state_of_a_bed_stops_its_patient_leaving() {
    let s = state().await;
    // As data from before FR-266 can be: a patient in a bed that says something else.
    for (state, after) in [
        (BedStatus::OutOfService, BedStatus::OutOfService),
        (BedStatus::Cleaning, BedStatus::Cleaning),
        (BedStatus::Reserved, BedStatus::Reserved),
        (BedStatus::Available, BedStatus::Cleaning),
        (BedStatus::Occupied, BedStatus::Cleaning),
    ] {
        let b = any_bed(&s).await;
        let adm = s
            .adt
            .admit(Uuid::new_v4(), b, &clerk())
            .await
            .unwrap()
            .admission
            .id;
        BedRepository::set_status_unchecked(&s.db, b, state)
            .await
            .unwrap();
        s.adt
            .discharge(adm, &clerk())
            .await
            .unwrap_or_else(|e| panic!("{state:?}: {e:?}"));
        assert_eq!(bed(&s, b).await.status, after, "{state:?}");
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_discharge_records_the_end_and_cancelling_it_clears_the_end() {
    let s = state().await;
    let person = Uuid::new_v4();
    let people = Arc::new(StubPersonClient::new());
    let mut data = serde_json::Map::new();
    data.insert(
        "name".into(),
        json!({ "given": ["Ada"], "family": "Lovelace" }),
    );
    people.insert(Person { id: person, data });
    let b = any_bed(&s).await;
    let adm = s.adt.admit(person, b, &clerk()).await.unwrap().admission.id;
    assert_eq!(encounter_of(&s, adm).await.period_end, None);
    let left = s.adt.discharge(adm, &clerk()).await.unwrap();
    let enc = encounter_of(&s, adm).await;
    let end = enc.period_end.expect("no end recorded");
    assert!((end.as_microsecond() - left.discharged_at.as_microsecond()).abs() <= 1);

    let req = Request::get(format!("/fhir/Encounter/{}", enc.id))
        .body(Body::empty())
        .unwrap();
    let (_, shown) = call(&s, true, req).await;
    let period = shown.get("actualPeriod").unwrap_or(&shown["period"]);
    assert!(period["end"].is_string(), "{shown}");

    // The A03 made from the event the service really wrote carries it in PV1-45.
    let row = s
        .db
        .one(Stmt::new(
            "SELECT payload FROM outbox_events WHERE event_type = 'EncounterDischarged' AND payload->>'admission_id' = $1::uuid::text",
            [adm.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let seen = Arc::new(Mutex::new(String::new()));
    let log = seen.clone();
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (mut r, mut w) = stream.into_split();
        let frame = mllp::read_frame(&mut r).await.unwrap().unwrap();
        *log.lock().unwrap() = String::from_utf8_lossy(&frame).into_owned();
        mllp::write_frame(
            &mut w,
            b"MSH|^~\\&|X|Y|PAS|HOSP|20261116||ACK|1|P|2.5\rMSA|AA|1\r",
        )
        .await
        .unwrap();
        w.shutdown().await.unwrap();
    });
    Hl7v2MllpPublisher::new(s.db.clone(), addr, "PAS", "EMR")
        .with_person_client(people)
        .publish(DomainEvent::new(
            "EncounterDischarged",
            row.col("payload").unwrap(),
        ))
        .await
        .unwrap();
    peer.await.unwrap();
    let frame = seen.lock().unwrap().clone();
    let pv1 = frame.split('\r').find(|l| l.starts_with("PV1")).unwrap();
    let field = |n: usize| pv1.split('|').nth(n).unwrap_or("").to_string();
    assert_eq!(field(44), encode::fmt_ts(enc.period_start), "{pv1}");
    assert_eq!(field(45), encode::fmt_ts(end), "{pv1}");

    s.adt.cancel_discharge(adm, &clerk()).await.unwrap();
    assert_eq!(encounter_of(&s, adm).await.period_end, None);
}

/// FND-69: the state of a bed is changed only by someone who has seen it as it is, also while a patient is in it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_stale_change_to_an_occupied_bed_and_a_change_to_an_unknown_one_are_refused() {
    let s = state().await;
    let b = any_bed(&s).await;
    let before = bed(&s, b).await.updated_at;
    s.adt.admit(Uuid::new_v4(), b, &clerk()).await.unwrap();
    let closed = BedStatus::OutOfService;
    let stale = s
        .resources
        .set_bed_status_if_unchanged(b, closed, Some(before), &clerk())
        .await;
    assert!(
        matches!(stale, Err(Error::PreconditionFailed(_))),
        "{stale:?}"
    );
    assert!(!bed(&s, b).await.closure_pending);
    let unknown = s
        .resources
        .set_bed_status_if_unchanged(Uuid::new_v4(), closed, None, &clerk())
        .await;
    assert!(matches!(unknown, Err(Error::NotFound(_))), "{unknown:?}");
}

/// A transfer for someone who is not admitted is refused, and says so without naming them.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_transfer_message_for_someone_not_admitted_is_refused() {
    let s = state().await;
    let tag = Uuid::new_v4().simple().to_string();
    let p = place(&s.db, &tag[..8]).await;
    let to = format!("{}^{}^{}", p.ward, p.room, &tag[..8]);
    let known = hl7(&s, "patient", "ADT^A28", &tag, "").await;
    assert!(known.contains("MSA|AA"), "{known}");
    let ack = hl7(&s, "transfer", "ADT^A02", &tag, &to).await;
    assert!(ack.contains("MSA|AE"), "{ack}");
    assert!(ack.contains("no open admission for person"), "{ack}");
    assert!(!ack.contains("Lovelace"), "{ack}");
    assert_eq!(bed(&s, p.bed).await.status, BedStatus::Available);
}

/// An ADT message with the time of its event (EVN-6) and the start and end of the stay (PV1-44 and PV1-45).
async fn adt(s: &AppState, event: &str, mrn: &str, at: &str, times: [&str; 3]) -> String {
    let path = match event {
        "A01" => "admit",
        "A02" => "transfer",
        "A03" => "discharge",
        _ => "register",
    };
    let [happened, start, end] = times;
    let gap = "|".repeat(41);
    let body = format!(
        "MSH|^~\\&|EMR|WARDS|PAS|HOSP|20261116120000||ADT^{event}|{}|P|2.5\r\
         EVN|{event}|20261116120000||||{happened}\r\
         PID|1||{mrn}^^^HOSP^MR||Lovelace^Ada||19900115|F\rPV1|1|I|{at}{gap}{start}|{end}\r",
        Uuid::new_v4().simple()
    );
    let r = router(s.clone())
        .oneshot(
            Request::post(format!("/api/hl7/v2/{path}"))
                .header("content-type", "application/hl7-v2")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    String::from_utf8(to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
}

/// FND-130, FR-281: messages that waited, say while the network was down, say when things happened.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_stay_told_late_has_the_times_it_happened_at() {
    let s = state().await;
    let code = || Uuid::new_v4().simple().to_string();
    let (c1, c2) = (code(), code());
    let (b1, b2) = (place(&s.db, &c1).await.bed, place(&s.db, &c2).await.bed);
    let (at1, at2) = (format!("^^{c1}"), format!("^^{c2}"));
    let mrn = format!("M{}", code());
    let now = jiff::Timestamp::now();
    let ago = |hours: i64| {
        let t = now - jiff::SignedDuration::from_hours(hours);
        jiff::Timestamp::from_second(t.as_second()).unwrap()
    };
    let text = |t: jiff::Timestamp| t.strftime("%Y%m%d%H%M%S+0000").to_string();
    let taken = |ack: &str| {
        assert!(ack.contains("MSA|AA"), "{ack}");
        assert!(!ack.contains("time=received"), "{ack}");
    };

    taken(&adt(&s, "A01", &mrn, &at1, [&text(ago(40)), &text(ago(50)), ""]).await);
    // The start of the stay comes with a transfer too, and is not when the patient moved.
    taken(&adt(&s, "A02", &mrn, &at2, [&text(ago(30)), &text(ago(50)), ""]).await);
    taken(&adt(&s, "A03", &mrn, &at2, ["", &text(ago(50)), &text(ago(20))]).await);
    let rows = s
        .db
        .all(Stmt::new(
            "SELECT ba.bed_id, ba.assigned_at, ba.released_at, e.period_start, e.period_end, e.person_id, \
                    a.admitted_at, d.discharged_at, t.transferred_at \
             FROM bed_assignments ba JOIN encounters e ON e.id = ba.encounter_id \
             JOIN admissions a ON a.encounter_id = e.id JOIN discharges d ON d.admission_id = a.id \
             JOIN transfers t ON t.admission_id = a.id WHERE ba.bed_id = ANY($1) ORDER BY ba.assigned_at",
            [vec![b1, b2].into()],
        ))
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    for (row, bed, from, to) in [(&rows[0], b1, 50, 30), (&rows[1], b2, 30, 20)] {
        assert_eq!(row.col::<Uuid>("bed_id").unwrap(), bed);
        for (column, hours) in [
            ("assigned_at", from),
            ("released_at", to),
            ("period_start", 50),
            ("admitted_at", 50),
            ("transferred_at", 30),
            ("discharged_at", 20),
            ("period_end", 20),
        ] {
            let t: Option<jiff::Timestamp> = row.col(column).unwrap();
            assert_eq!(t, Some(ago(hours)), "{column}");
        }
    }
    let person: Uuid = rows[0].col("person_id").unwrap();

    // Times that cannot be right: the events are recorded, as now, and the acknowledgement says so.
    let c3 = code();
    place(&s.db, &c3).await;
    let c4 = code();
    place(&s.db, &c4).await;
    for (event, code, times) in [
        // Before the patient left their last bed.
        ("A01", &c3, ["".to_string(), text(ago(21)), String::new()]),
        // Before they came to the bed they are in.
        ("A02", &c4, [text(ago(1)), String::new(), String::new()]),
        // Still to come.
        ("A03", &c4, [String::new(), String::new(), text(ago(-2))]),
    ] {
        let [a, b, c] = &times;
        let ack = adt(&s, event, &mrn, &format!("^^{code}"), [a, b, c]).await;
        assert!(
            ack.contains("MSA|AA") && ack.contains("time=received"),
            "{event} {ack}"
        );
    }
    let row = s
        .db
        .one(Stmt::new(
            "SELECT count(*) AS n FROM bed_assignments ba JOIN encounters e ON e.id = ba.encounter_id \
             WHERE e.person_id = $1 AND ba.assigned_at >= $2 AND ba.released_at >= ba.assigned_at \
               AND ba.released_at <= now() + interval '5 minutes'",
            [person.into(), now.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.col::<i64>("n").unwrap(), 2);

    // A bed is not somebody's before the last patient left it.
    BedRepository::update_status(&s.db, b2, BedStatus::Available)
        .await
        .unwrap();
    let other = format!("M{}", code());
    let ack = adt(&s, "A01", &other, &at2, ["", &text(ago(25)), ""]).await;
    assert!(ack.contains("time=received"), "{ack}");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_visit_registered_late_began_when_the_patient_came() {
    let s = state().await;
    let began = async |start: &str| {
        let mrn = format!("M{}", Uuid::new_v4().simple());
        let ack = adt(&s, "A04", &mrn, "", ["", start, ""]).await;
        assert!(ack.contains("MSA|AA"), "{ack}");
        let at = ack.find("encounter=").unwrap() + 10;
        let id = Uuid::parse_str(&ack[at..at + 36]).unwrap();
        let e = EncounterRepository::find_by_id(&s.db, id)
            .await
            .unwrap()
            .unwrap();
        (e.period_start, ack.contains("time=received"))
    };
    let before = jiff::Timestamp::now();
    let came = "2026-12-01T09:00:00Z".parse::<jiff::Timestamp>().unwrap();
    assert_eq!(began("202612010900+0000").await, (came, false));
    let (start, said) = began("20990101120000+0000").await;
    assert!(said && start >= before - jiff::SignedDuration::from_secs(1));
    assert!(!began("").await.1);
}

/// `POST` to an admission with the version just read.
async fn act_on(s: &AppState, admission: &str, what: &str, body: Value) -> (StatusCode, Value) {
    let uri = format!("/api/admissions/{admission}");
    let read = Request::get(&uri).body(Body::empty()).unwrap();
    let (_, seen) = call(s, false, read).await;
    let version = seen["data"]["updated_at"].as_str().unwrap();
    let req = Request::post(format!("{uri}/{what}"))
        .header("content-type", "application/json")
        .header("if-match", format!("\"{version}\""))
        .body(Body::from(body.to_string()))
        .unwrap();
    call(s, false, req).await
}

async fn post_json(s: &AppState, uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::post(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    call(s, uri.starts_with("/fhir"), req).await
}

/// To the second, so that what is written is what is read.
fn hours_ago(hours: i64) -> jiff::Timestamp {
    let t = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(hours);
    jiff::Timestamp::from_second(t.as_second()).unwrap()
}

/// FND-131, FR-282: a member of staff records a stay after it happened.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_stay_entered_late_has_the_times_the_person_gave() {
    let s = state().await;
    let (b1, b2) = (any_bed(&s).await, any_bed(&s).await);
    let person = Uuid::new_v4();
    let (came, moved, left) = (hours_ago(50), hours_ago(30), hours_ago(20));
    let refused = |(status, body): (StatusCode, Value), why: &str| {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.to_string().contains(why), "{why}: {body}");
    };
    let admit =
        |bed: Uuid, at: Value| json!({ "person_id": person, "bed_id": bed, "admitted_at": at });

    // What cannot be right is refused, and nothing is written.
    for (at, why) in [
        (json!(hours_ago(-2)), "in the future"),
        (json!("0026-12-24T22:10:00Z"), "before 1900"),
    ] {
        refused(post_json(&s, "/api/admissions", admit(b1, at)).await, why);
    }
    // A time with no offset is not an instant.
    let no_offset = admit(b1, json!("2026-12-24T22:10:00"));
    let (status, body) = post_json(&s, "/api/admissions", no_offset).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["errors"][0]["pointer"], "#/admitted_at");
    assert_eq!(count(&s, ACTIVE_BEDS, person).await, 0);
    assert_eq!(bed(&s, b1).await.status, BedStatus::Available);

    let (status, body) = post_json(&s, "/api/admissions", admit(b1, json!(came))).await;
    assert!(status.is_success(), "{body}");
    let of = &body["data"];
    for at in [
        &of["admission"]["admitted_at"],
        &of["encounter"]["period_start"],
        &of["bed_assignment"]["assigned_at"],
    ] {
        assert_eq!(at, &json!(came));
    }
    let id = of["admission"]["id"].as_str().unwrap().to_string();
    let to = |at| json!({ "new_bed_id": b2, "transferred_at": at });
    refused(
        act_on(&s, &id, "transfer", to(hours_ago(51))).await,
        "came to the bed",
    );
    let (status, body) = act_on(&s, &id, "transfer", to(moved)).await;
    assert!(status.is_success(), "{body}");
    assert_eq!(body["data"]["transferred_at"], json!(moved));
    let gone = |at| json!({ "discharged_at": at });
    refused(
        act_on(&s, &id, "discharge", gone(hours_ago(31))).await,
        "came to the bed",
    );
    refused(
        act_on(&s, &id, "discharge", gone(hours_ago(-1))).await,
        "in the future",
    );
    let (status, body) = act_on(&s, &id, "discharge", gone(left)).await;
    assert!(status.is_success(), "{body}");
    assert_eq!(body["data"]["discharged_at"], json!(left));
    let stay = encounter_of(&s, Uuid::parse_str(&id).unwrap()).await;
    assert_eq!((stay.period_start, stay.period_end), (came, Some(left)));

    // The next stay cannot begin before this one ended; at that moment it can.
    let b3 = any_bed(&s).await;
    let early = admit(b3, json!(hours_ago(21)));
    refused(
        post_json(&s, "/api/admissions", early).await,
        "last stay ended",
    );
    let (status, body) = post_json(&s, "/api/admissions", admit(b3, json!(left))).await;
    assert!(status.is_success(), "{body}");
    assert_eq!(body["data"]["admission"]["admitted_at"], json!(left));
    // With no time, and with no body, it is now.
    let id = body["data"]["admission"]["id"].as_str().unwrap();
    let before = jiff::Timestamp::now() - jiff::SignedDuration::from_secs(1);
    let (status, body) = act_on(&s, id, "discharge", json!({})).await;
    assert!(status.is_success(), "{body}");
    let at: jiff::Timestamp = body["data"]["discharged_at"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(at >= before, "{at}");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_admission_from_a_visit_or_by_fhir_is_entered_late_too() {
    let s = state().await;
    // A visit that became an admission.
    let person = Uuid::new_v4();
    let (came, admitted) = (hours_ago(9), hours_ago(5));
    let mut visit = Encounter::new(person, EncounterClass::Emergency);
    visit.period_start = came;
    visit.status = EncounterStatus::Arrived;
    EncounterRepository::create(&s.db, &visit).await.unwrap();
    let bed = any_bed(&s).await;
    let promote = |at| {
        let body = json!({ "person_id": person, "bed_id": bed, "admitted_at": at });
        post_json(&s, "/api/admissions/change-to-inpatient", body)
    };
    let (status, body) = promote(hours_ago(10)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.to_string().contains("before the visit began"),
        "{body}"
    );
    let (status, body) = promote(admitted).await;
    assert!(status.is_success(), "{body}");
    let of = &body["data"];
    assert_eq!(of["admission"]["admitted_at"], json!(admitted));
    assert_eq!(of["bed_assignment"]["assigned_at"], json!(admitted));
    assert_eq!(of["encounter"]["period_start"], json!(came));

    // By FHIR.
    let (person, bed) = (Uuid::new_v4(), any_bed(&s).await);
    let bundle = |period: Value| {
        json!({ "resourceType": "Bundle", "type": "transaction", "entry": [{
            "resource": {
                "resourceType": "Encounter", "status": "in-progress",
                "class": [{ "coding": [{ "code": "IMP" }] }],
                "subject": { "reference": format!("Patient/{person}") },
                "location": [{ "location": { "reference": format!("Location/{bed}") } }],
                "actualPeriod": period,
            },
            "request": { "method": "POST", "url": "Encounter" },
        }]})
    };
    for (period, why) in [
        (json!({ "start": hours_ago(-1) }), "in the future"),
        (json!({ "start": "2026-12-24" }), "actualPeriod.start"),
        (
            json!({ "start": hours_ago(4), "end": hours_ago(3) }),
            "actualPeriod.end",
        ),
    ] {
        let (status, body) = post_json(&s, "/fhir", bundle(period)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.to_string().contains(why), "{body}");
    }
    assert_eq!(count(&s, ACTIVE_BEDS, person).await, 0);
    let came = hours_ago(4);
    let (status, body) = post_json(&s, "/fhir", bundle(json!({ "start": came }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let at = body["entry"][0]["response"]["location"].as_str().unwrap();
    let read = Request::get(format!("/fhir/{at}"))
        .body(Body::empty())
        .unwrap();
    let (_, saved) = call(&s, true, read).await;
    assert_eq!(saved["actualPeriod"]["start"], json!(came), "{saved}");
}
