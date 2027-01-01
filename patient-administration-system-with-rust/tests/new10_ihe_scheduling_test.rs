//! NEW-10: IHE ITI Scheduling `$find`, `$hold` and `$book` over the existing booking rules. Needs PostgreSQL:
//! `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::Error;
use patient_administration_system::api::fhir::fhir_router;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::slot::SlotRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::models::appointment::CancellationReason;
use patient_administration_system::models::schedule::{ScheduleOwner, Slot};
use patient_administration_system::scheduling::ProposalStatus;
use patient_administration_system::scheduling::ihe::FindQuery;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

fn at(days: i64, hour: i8) -> Timestamp {
    let d = patient_administration_system::time::utc_date(
        Timestamp::now() + patient_administration_system::time::try_days(days).unwrap(),
    );
    patient_administration_system::time::utc(d.year(), d.month(), d.day(), hour, 0, 0)
}

async fn post(app: &axum::Router, op: &str, body: Value) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::post(format!("/fhir/r4/Appointment/{op}"))
                .header("content-type", "application/fhir+json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let ctype = res.headers()["content-type"].to_str().unwrap().to_string();
    assert!(ctype.contains("fhirVersion=4.0"), "{ctype}");
    (
        status,
        serde_json::from_slice(&to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap(),
    )
}

fn find_body(patient: Uuid, practitioner: Uuid, days: (i64, i64)) -> Value {
    json!({"resourceType": "Parameters", "parameter": [
        {"name": "start", "valueDateTime": at(days.0, 0)},
        {"name": "end", "valueDateTime": at(days.1, 0)},
        {"name": "practitioner", "valueReference": {"reference": format!("Practitioner/{practitioner}")}},
        {"name": "patient-reference", "valueReference": {"reference": format!("Patient/{patient}")}},
    ]})
}

fn reference(id: &str) -> Value {
    json!({"resourceType": "Parameters", "parameter": [
        {"name": "appointment-reference", "valueReference": {"reference": format!("Appointment/{id}")}},
    ]})
}

fn ids(bundle: &Value) -> Vec<String> {
    bundle["entry"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["resource"]["id"].as_str().unwrap().to_string())
        .collect()
}

fn slot_of(bundle: &Value, i: usize) -> String {
    bundle["entry"][i]["resource"]["slot"][0]["reference"]
        .as_str()
        .unwrap()
        .trim_start_matches("Slot/")
        .to_string()
}

async fn both(
    db: &patient_administration_system::db::sql::Pool,
    id: Uuid,
) -> (String, bool, i64, String) {
    let r = db.one(Stmt::new("SELECT a.status, (a.end_datetime - a.start_datetime) AS len, a.slot_id IS NOT NULL AS has_slot, \
                        (SELECT count(*) FROM audit_log WHERE entity_type = 'appointment' AND entity_id = a.id AND action = 'book') AS audited, \
                        (SELECT status FROM slots WHERE id = a.slot_id) AS slot_status \
                 FROM appointments a WHERE a.id = $1",
                [id.into()],
            ),
        )
        .await
        .unwrap()
        .unwrap();
    (
        r.col::<String>("status").unwrap(),
        r.col::<bool>("has_slot").unwrap(),
        r.col::<i64>("audited").unwrap(),
        r.col::<String>("slot_status").unwrap(),
    )
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn find_hold_and_book_follow_the_booking_rules_and_a_hold_expires() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = fhir_router(state.clone());
    let sys = UserContext::system();
    let sched = common::new_schedule(&state.db).await;
    let ScheduleOwner::Practitioner(doctor) = sched.owner else {
        panic!("a practitioner schedule");
    };
    let mut slots = Vec::new();
    for hour in [9, 10, 11, 12] {
        slots.push(
            SlotRepository::create(
                &state.db,
                &Slot::new(
                    sched.id,
                    at(30, hour),
                    at(30, hour) + SignedDuration::from_mins(15),
                ),
            )
            .await
            .unwrap(),
        );
    }
    let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());

    // $find: the four slots, earliest first, each proposed to the patient.
    let (status, found) = post(&app, "$find", find_body(a, doctor, (29, 32))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found["resourceType"], "Bundle");
    assert_eq!(found["total"], 4);
    let order: Vec<_> = (0..4).map(|i| slot_of(&found, i)).collect();
    let expected: Vec<_> = slots.iter().map(|s| s.id.to_string()).collect();
    assert_eq!(order, expected, "time order and nothing else");
    assert_eq!(found["entry"][0]["resource"]["status"], "proposed");
    assert_eq!(
        found["entry"][0]["resource"]["requestedPeriod"],
        json!([{ "start": at(29, 0), "end": at(32, 0) }]),
        "the window asked for, not the slot's own times"
    );
    assert_eq!(
        common::audit_count(&state.db, a, "find").await,
        1,
        "the proposals made for a patient are audited"
    );
    let nobody = Uuid::new_v4();
    let (_, none) = post(&app, "$find", find_body(nobody, Uuid::new_v4(), (29, 32))).await;
    assert_eq!(none["total"], 0);
    assert_eq!(
        common::audit_count(&state.db, nobody, "find").await,
        0,
        "nothing was proposed, so there is nothing to audit"
    );
    let first = ids(&found)[0].clone();

    // $hold: pending, and nobody else can book or be offered that slot.
    let (status, held) = post(&app, "$hold", reference(&first)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(held["entry"][0]["resource"]["status"], "pending");
    let (_, for_b) = post(&app, "$find", find_body(b, doctor, (29, 32))).await;
    assert_eq!(for_b["total"], 3, "the held slot is left out for B");
    assert!(!(0..3).any(|i| slot_of(&for_b, i) == slots[0].id.to_string()));
    let native = state.scheduling.book_slot(slots[0].id, b, &sys).await;
    assert!(native.is_err(), "the native route respects the hold");

    // $book: booked, and the same as a native booking of another slot.
    let (status, booked) = post(&app, "$book", reference(&first)).await;
    assert_eq!(status, StatusCode::OK);
    let appt = &booked["entry"][0]["resource"];
    assert_eq!(appt["status"], "booked");
    let ihe_id: Uuid = appt["id"].as_str().unwrap().parse().unwrap();
    let native = state
        .scheduling
        .book_slot(slots[1].id, c, &sys)
        .await
        .unwrap();
    assert_eq!(
        both(&state.db, ihe_id).await,
        both(&state.db, native.id).await
    );
    assert_eq!(both(&state.db, ihe_id).await.0, "booked");
    // Booking it again, or holding it, is refused as no longer available or already booked.
    let (status, _) = post(&app, "$book", reference(&first)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, gone) = post(&app, "$hold", reference(&first)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(gone["issue"][0]["severity"], "fatal");
    assert_eq!(gone["issue"][0]["code"], "not-found");

    // A hold that has run out lets someone else book the slot.
    let (_, again) = post(&app, "$find", find_body(b, doctor, (29, 32))).await;
    assert_eq!(again["total"], 2, "slots 3 and 4");
    let lapsed: Uuid = ids(&again)[0].parse().unwrap();
    let lapsed_slot: Uuid = slot_of(&again, 0).parse().unwrap();
    state
        .scheduling
        .hold_proposal(
            lapsed,
            Timestamp::now() - SignedDuration::from_mins(20),
            SignedDuration::from_mins(10),
            &sys,
        )
        .await
        .unwrap();
    let taken = state.scheduling.book_slot(lapsed_slot, c, &sys).await;
    assert!(taken.is_ok(), "the hold ran out ten minutes ago: {taken:?}");

    // Refusals name what is wrong.
    let bad = json!({"resourceType": "Parameters", "parameter": [
        {"name": "specialty", "valueString": "cardiology"},
        {"name": "patient-reference", "valueReference": {"reference": format!("Patient/{a}")}},
    ]});
    let (status, out) = post(&app, "$find", bad).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        out["issue"][0]["diagnostics"]
            .as_str()
            .unwrap()
            .contains("specialty")
    );
    let (status, _) = post(
        &app,
        "$find",
        json!({"resourceType": "Parameters", "parameter": []}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a patient is required");
    let (status, _) = post(&app, "$hold", reference(&Uuid::new_v4().to_string())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The edges of a proposal's hour and of a hold: each moment is given, so nothing waits on a clock.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_proposal_and_a_hold_end_at_their_moment_and_a_booked_one_is_never_held_again() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let sys = UserContext::system();
    let svc = &state.scheduling;
    let sched = common::new_schedule(&state.db).await;
    let ScheduleOwner::Practitioner(doctor) = sched.owner else {
        panic!("a practitioner schedule");
    };
    for hour in [9, 10] {
        let s = Slot::new(
            sched.id,
            at(30, hour),
            at(30, hour) + SignedDuration::from_mins(15),
        );
        SlotRepository::create(&state.db, &s).await.unwrap();
    }
    let min = SignedDuration::from_mins;
    let t0 = at(1, 0);
    let find = async |patient: Uuid| {
        let q = FindQuery {
            patient,
            start: at(29, 0),
            end: at(32, 0),
            practitioner: Some(doctor),
            location: None,
            count: 10,
        };
        svc.find_proposals(&q, t0, &sys).await.unwrap()
    };
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let (for_a, for_b) = (find(a).await, find(b).await);
    assert_eq!((for_a.len(), for_b.len()), (2, 2));
    assert_eq!(for_a[0].expires_at, t0 + min(60));

    // A proposal lapses at its hour, for a hold and for a booking.
    let late = t0 + min(60);
    let held = svc.hold_proposal(for_a[0].id, late, min(10), &sys).await;
    assert!(matches!(held, Err(Error::NotFound(_))), "{held:?}");
    let booked = svc.book_proposal(for_a[0].id, None, late, &sys).await;
    assert!(matches!(booked, Err(Error::NotFound(_))), "{booked:?}");

    // A hold that is running is returned as it is, and not made longer; one that has run out starts again.
    let hold = async |id: Uuid, now: Timestamp| svc.hold_proposal(id, now, min(10), &sys).await;
    let first = hold(for_a[0].id, t0).await.unwrap();
    assert_eq!(first.status, ProposalStatus::Held);
    assert_eq!(first.expires_at, t0 + min(10));
    let same = hold(for_a[0].id, t0 + min(5)).await.unwrap();
    assert_eq!(same.expires_at, t0 + min(10), "not extended");
    let again = hold(for_a[0].id, t0 + min(10)).await.unwrap();
    assert_eq!(again.expires_at, t0 + min(20), "it had run out");
    assert_eq!(
        common::audit_count(&state.db, for_a[0].id, "hold").await,
        2,
        "asking about a running hold is not another hold"
    );

    // While it runs nobody else can hold the slot; at its end they can.
    let other = hold(for_b[0].id, t0 + min(19)).await;
    assert!(matches!(other, Err(Error::NotFound(_))), "{other:?}");
    let other = hold(for_b[0].id, t0 + min(20)).await.unwrap();
    assert_eq!(other.status, ProposalStatus::Held);

    // Booked, then cancelled: the slot is free again, and the old proposal still cannot be used.
    let (p, appt) = svc
        .book_proposal(for_a[1].id, None, t0, &sys)
        .await
        .unwrap();
    assert_eq!(p.status, ProposalStatus::Booked);
    assert_eq!(p.appointment_id, Some(appt.id));
    svc.cancel(appt.id, CancellationReason::PatientRequest, &sys)
        .await
        .unwrap();
    let held = hold(for_a[1].id, t0).await;
    assert!(matches!(held, Err(Error::NotFound(_))), "{held:?}");
    let booked = svc.book_proposal(for_a[1].id, None, t0, &sys).await;
    assert!(matches!(booked, Err(Error::Conflict(_))), "{booked:?}");

    // A patient who has another appointment at that time cannot hold the slot.
    let elsewhere = common::new_schedule(&state.db).await;
    let clash = Slot::new(elsewhere.id, at(30, 10), at(30, 10) + min(15));
    let clash = SlotRepository::create(&state.db, &clash).await.unwrap();
    svc.book_slot(clash.id, b, &sys).await.unwrap();
    let held = hold(for_b[1].id, t0).await;
    assert!(matches!(held, Err(Error::Conflict(_))), "{held:?}");
}

/// FND-181 (FR-191): what the booker says is kept, not taken and dropped.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_comment_of_a_booking_is_the_reason_of_the_visit() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = fhir_router(state.clone());
    let sched = common::new_schedule(&state.db).await;
    let ScheduleOwner::Practitioner(doctor) = sched.owner else {
        panic!("a practitioner schedule");
    };
    let start = at(30, 9);
    let slot = Slot::new(sched.id, start, start + SignedDuration::from_mins(15));
    SlotRepository::create(&state.db, &slot).await.unwrap();
    let person = Uuid::new_v4();
    let (_, found) = post(&app, "$find", find_body(person, doctor, (29, 32))).await;
    let mut body = reference(&ids(&found)[0]);
    let comment = |v: Value| json!({"name": "comment", "valueString": v});
    for bad in [json!("x".repeat(501)), json!("a\u{7}b"), json!(7)] {
        let mut refused = body.clone();
        refused["parameter"]
            .as_array_mut()
            .unwrap()
            .push(comment(bad));
        assert_eq!(
            post(&app, "$book", refused).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    body["parameter"]
        .as_array_mut()
        .unwrap()
        .push(comment(json!(" Needs the ground floor ")));
    let (status, booked) = post(&app, "$book", body).await;
    assert_eq!(status, StatusCode::OK, "{booked}");
    let id = booked["entry"][0]["resource"]["id"].as_str().unwrap();
    let row = state
        .db
        .one(Stmt::new(
            "SELECT reason FROM appointments WHERE id = $1",
            [id.parse::<Uuid>().unwrap().into()],
        ))
        .await
        .unwrap()
        .unwrap();
    let reason: Option<String> = row.col("reason").unwrap();
    assert_eq!(reason.as_deref(), Some("Needs the ground floor"));
}
