//! CORE-1: referral management. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::slot::SlotRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::models::schedule::Slot;
use patient_administration_system::models::waitlist::Priority;
use patient_administration_system::referrals::NewReferral;
use tower::ServiceExt;
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

struct W {
    s: AppState,
    service: String,
    schedule: Uuid,
}

async fn world() -> W {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let service = format!("svc-{}", Uuid::new_v4());
    let schedule = common::new_schedule_for(&s.db, &service).await.id;
    W {
        s,
        service,
        schedule,
    }
}

fn new(w: &W, person: Uuid, ubrn: Option<&str>) -> NewReferral {
    NewReferral {
        person_id: person,
        source: "e-rs".into(),
        external_ref: ubrn.map(String::from),
        target_service: w.service.clone(),
        reason: Some("chest pain".into()),
        referring_worker_id: None,
        received_at: None,
    }
}

async fn slot_in(w: &W, days: i64) -> Uuid {
    common::free_slot(&w.s.db, w.schedule, days).await.id
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn receiving_the_same_reference_twice_is_one_referral() {
    let w = world().await;
    let (person, ubrn) = (Uuid::new_v4(), format!("UBRN{}", Uuid::new_v4().simple()));
    let (a, dup) =
        w.s.referrals
            .create(new(&w, person, Some(&ubrn)), &sys())
            .await
            .unwrap();
    assert!(!dup);
    assert_eq!((a.status.as_str(), a.source.as_str()), ("received", "e-rs"));
    let (b, dup) =
        w.s.referrals
            .create(new(&w, person, Some(&ubrn)), &sys())
            .await
            .unwrap();
    assert!(dup);
    assert_eq!(a.id, b.id);
    // The same reference for another patient is a conflict, not a silent merge.
    assert!(
        w.s.referrals
            .create(new(&w, Uuid::new_v4(), Some(&ubrn)), &sys())
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_referral_must_be_well_formed() {
    let w = world().await;
    let p = Uuid::new_v4();
    let mut bad = new(&w, p, Some("U1"));
    bad.source = "fax".into();
    assert!(w.s.referrals.create(bad, &sys()).await.is_err());
    assert!(
        w.s.referrals
            .create(new(&w, p, None), &sys())
            .await
            .is_err(),
        "e-RS needs its UBRN"
    );
    let mut blank = new(&w, p, Some("U2"));
    blank.target_service = "  ".into();
    assert!(w.s.referrals.create(blank, &sys()).await.is_err());
    let mut gp = new(&w, p, None);
    gp.source = "gp".into();
    w.s.referrals
        .create(gp, &sys())
        .await
        .expect("a GP referral may have no reference");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_earliest_free_slot_of_the_service_is_booked_and_linked() {
    let w = world().await;
    let (_late, early, _mid) = (
        slot_in(&w, 9).await,
        slot_in(&w, 3).await,
        slot_in(&w, 6).await,
    );
    // Not the earliest: a slot in the past, a busy one, and one of another service.
    let past = SlotRepository::create(
        &w.s.db,
        &Slot::new(
            w.schedule,
            Timestamp::now() - patient_administration_system::time::days(1),
            Timestamp::now() - patient_administration_system::time::days(1)
                + SignedDuration::from_mins(30),
        ),
    )
    .await
    .unwrap();
    assert!(past.start_datetime < Timestamp::now());
    let other = common::new_schedule_for(&w.s.db, &format!("other-{}", Uuid::new_v4()))
        .await
        .id;
    common::free_slot(&w.s.db, other, 1).await;

    let person = Uuid::new_v4();
    let (r, _) =
        w.s.referrals
            .create(
                new(&w, person, Some(&format!("U{}", Uuid::new_v4().simple()))),
                &sys(),
            )
            .await
            .unwrap();
    let b =
        w.s.referrals
            .book_first_available(r.id, &sys())
            .await
            .unwrap();
    assert_eq!(b.appointment.slot_id, Some(early));
    assert_eq!(b.appointment.person_id, person);
    assert_eq!(b.referral.status, "booked");
    assert_eq!(
        b.referral.appointment_id,
        Some(b.appointment.id),
        "the link is stored"
    );
    let stored =
        w.s.db
            .one(Stmt::new(
                "SELECT referral_id FROM appointments WHERE id = $1",
                [b.appointment.id.into()],
            ))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        stored.col::<Option<Uuid>>("referral_id").unwrap(),
        Some(r.id)
    );
    assert_eq!(
        common::audit_count(&w.s.db, r.id, "booked_first_available").await,
        1
    );
    // Booked once.
    assert!(
        w.s.referrals
            .book_first_available(r.id, &sys())
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn with_nothing_free_the_referral_stays_open_and_says_so() {
    let w = world().await;
    let (r, _) =
        w.s.referrals
            .create(
                new(
                    &w,
                    Uuid::new_v4(),
                    Some(&format!("U{}", Uuid::new_v4().simple())),
                ),
                &sys(),
            )
            .await
            .unwrap();
    let err =
        w.s.referrals
            .book_first_available(r.id, &sys())
            .await
            .unwrap_err();
    assert!(
        err.to_string().contains("no free appointment") && err.to_string().contains("stays open"),
        "{err}"
    );
    assert_eq!(w.s.referrals.get(r.id).await.unwrap().status, "received");
    // A busy slot is not free either.
    let s = slot_in(&w, 4).await;
    w.s.scheduling
        .book_slot(s, Uuid::new_v4(), &sys())
        .await
        .unwrap();
    assert!(
        w.s.referrals
            .book_first_available(r.id, &sys())
            .await
            .is_err()
    );
    // Once one is free, it books.
    slot_in(&w, 5).await;
    w.s.referrals
        .book_first_available(r.id, &sys())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_slot_that_clashes_with_the_patients_other_appointment_is_skipped() {
    let w = world().await;
    let person = Uuid::new_v4();
    let first = slot_in(&w, 3).await;
    let second = slot_in(&w, 6).await;
    // The patient already has something at the same time as the earliest slot, elsewhere.
    let other = common::new_schedule_for(&w.s.db, "elsewhere").await.id;
    let f = SlotRepository::find_by_id(&w.s.db, first)
        .await
        .unwrap()
        .unwrap();
    let clash =
        SlotRepository::create(&w.s.db, &Slot::new(other, f.start_datetime, f.end_datetime))
            .await
            .unwrap();
    w.s.scheduling
        .book_slot(clash.id, person, &sys())
        .await
        .unwrap();
    let (r, _) =
        w.s.referrals
            .create(
                new(&w, person, Some(&format!("U{}", Uuid::new_v4().simple()))),
                &sys(),
            )
            .await
            .unwrap();
    let b =
        w.s.referrals
            .book_first_available(r.id, &sys())
            .await
            .unwrap();
    assert_eq!(
        b.appointment.slot_id,
        Some(second),
        "the clashing slot was skipped"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_referral_can_be_waitlisted_and_closed_and_listed() {
    let w = world().await;
    let (r, _) =
        w.s.referrals
            .create(
                new(
                    &w,
                    Uuid::new_v4(),
                    Some(&format!("U{}", Uuid::new_v4().simple())),
                ),
                &sys(),
            )
            .await
            .unwrap();
    let wl =
        w.s.referrals
            .waitlist(r.id, Priority::Urgent, &sys())
            .await
            .unwrap();
    assert_eq!(wl.status, "waitlisted");
    let entries = w.s.waitlist.list_by_service(&w.service).await.unwrap();
    assert!(
        entries.iter().any(|e| e.referral_id == Some(r.id)),
        "the entry is linked to the referral"
    );
    assert!(
        w.s.referrals
            .waitlist(r.id, Priority::Routine, &sys())
            .await
            .is_err(),
        "once"
    );

    // A waitlisted referral can still be booked.
    slot_in(&w, 4).await;
    let b =
        w.s.referrals
            .book_first_available(r.id, &sys())
            .await
            .unwrap();
    assert_eq!(b.referral.status, "booked");

    let (c, _) =
        w.s.referrals
            .create(
                new(
                    &w,
                    Uuid::new_v4(),
                    Some(&format!("U{}", Uuid::new_v4().simple())),
                ),
                &sys(),
            )
            .await
            .unwrap();
    let closed =
        w.s.referrals
            .close(c.id, Some("sent elsewhere"), &sys())
            .await
            .unwrap();
    assert_eq!(closed.status, "closed");
    assert!(w.s.referrals.close(c.id, None, &sys()).await.is_err());
    assert!(
        w.s.referrals
            .book_first_available(c.id, &sys())
            .await
            .is_err(),
        "a closed referral is not booked"
    );

    let booked =
        w.s.referrals
            .list(Some("booked"), Some(&w.service), 100)
            .await
            .unwrap();
    assert!(booked.iter().any(|x| x.id == r.id) && booked.iter().all(|x| x.status == "booked"));
    assert!(
        w.s.referrals
            .list(Some("nonsense"), None, 10)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_http_endpoints_receive_book_and_report() {
    let w = world().await;
    slot_in(&w, 4).await;
    let app = patient_administration_system::api::rest::router(w.s.clone());
    let call = |method: &'static str, uri: String, body: Option<serde_json::Value>| {
        let app = app.clone();
        async move {
            let mut b = Request::builder().method(method).uri(uri);
            let body = match body {
                Some(v) => {
                    b = b.header("content-type", "application/json");
                    Body::from(v.to_string())
                }
                None => Body::empty(),
            };
            let r = app.oneshot(b.body(body).unwrap()).await.unwrap();
            let st = r.status();
            (
                st,
                serde_json::from_slice::<serde_json::Value>(
                    &to_bytes(r.into_body(), 1 << 20).await.unwrap(),
                )
                .unwrap_or_default(),
            )
        }
    };
    let person = Uuid::new_v4();
    let body = serde_json::json!({ "person_id": person, "source": "e-rs", "external_ref": format!("U{}", Uuid::new_v4().simple()), "target_service": w.service });
    let (st, v) = call("POST", "/api/referrals".into(), Some(body.clone())).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["duplicate"], false);
    let id = v["data"]["referral"]["id"].as_str().unwrap().to_string();
    let (_, v2) = call("POST", "/api/referrals".into(), Some(body)).await;
    assert_eq!(v2["data"]["duplicate"], true);
    let (st, _) = call(
        "POST",
        "/api/referrals".into(),
        Some(serde_json::json!({ "person_id": person, "source": "pigeon", "target_service": "x" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, v) = call(
        "POST",
        format!("/api/referrals/{id}/book-first-available"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["referral"]["status"], "booked");
    let (st, v) = call(
        "POST",
        format!("/api/referrals/{id}/book-first-available"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    let (st, v) = call("GET", format!("/api/referrals/{id}"), None).await;
    assert_eq!(
        (st, v["data"]["status"].as_str()),
        (StatusCode::OK, Some("booked"))
    );
    let (st, _) = call("GET", format!("/api/referrals/{}", Uuid::new_v4()), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, v) = call(
        "GET",
        format!("/api/referrals?status=booked&service={}", w.service),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["data"].as_array().unwrap().len(), 1);
}

/// PCC-1: the lookup behind SCH-26 and SCH-27 finds the referral an appointment was booked from, with the
/// sender's reference, and finds nothing for an appointment booked another way.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_appointment_names_the_referral_it_was_booked_from() {
    let w = world().await;
    slot_in(&w, 3).await;
    let ubrn = format!("U{}", Uuid::new_v4().simple());
    let (r, _) =
        w.s.referrals
            .create(new(&w, Uuid::new_v4(), Some(&ubrn)), &sys())
            .await
            .unwrap();
    let b =
        w.s.referrals
            .book_first_available(r.id, &sys())
            .await
            .unwrap();
    let found = patient_administration_system::referrals::referral_of_appointment(
        &w.s.db,
        b.appointment.id,
    )
    .await
    .unwrap();
    assert_eq!(found, Some((r.id, Some(ubrn))));

    let direct = common::free_slot(&w.s.db, w.schedule, 5).await;
    let appt =
        w.s.scheduling
            .book_slot(direct.id, Uuid::new_v4(), &sys())
            .await
            .unwrap();
    assert_eq!(
        patient_administration_system::referrals::referral_of_appointment(&w.s.db, appt.id)
            .await
            .unwrap(),
        None
    );
}

/// PCC-2: the lifecycle table in `referrals::is_legal_move` is what the operations actually do. For every
/// from-state and every move, put a referral in the from-state and try the move.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_move_of_the_lifecycle_table_is_allowed_or_refused_as_written() {
    use patient_administration_system::referrals::{ReferralStatus as St, is_legal_move};
    let w = world().await;
    let other = format!("other-{}", Uuid::new_v4());
    for from in St::ALL {
        for to in St::ALL {
            if *to == St::Received {
                continue; // no operation moves a referral back to received
            }
            let (r, _) =
                w.s.referrals
                    .create(
                        new(
                            &w,
                            Uuid::new_v4(),
                            Some(&format!("U{}", Uuid::new_v4().simple())),
                        ),
                        &sys(),
                    )
                    .await
                    .unwrap();
            w.s.db
                .run(Stmt::new("UPDATE referrals SET status = $2, \
                       triaged_by = CASE WHEN $2 IN ('returned_with_advice','redirected') THEN 'Mr R' END, \
                       triaged_at = CASE WHEN $2 IN ('returned_with_advice','redirected') THEN now() END, \
                       redirected_to_service = CASE WHEN $2 = 'redirected' THEN 'elsewhere' END, \
                       redirected_referral_id = CASE WHEN $2 = 'redirected' THEN id END \
                       WHERE id = $1",
                    [r.id.into(), from.as_str().into()],
                ))
                .await
                .unwrap();
            let done = match to {
                St::Waitlisted => {
                    w.s.referrals
                        .waitlist(r.id, Priority::Routine, &sys())
                        .await
                        .map(|_| ())
                }
                St::Booked => {
                    slot_in(&w, 5).await;
                    w.s.referrals
                        .book_first_available(r.id, &sys())
                        .await
                        .map(|_| ())
                }
                St::Closed => w.s.referrals.close(r.id, None, &sys()).await.map(|_| ()),
                St::ReturnedWithAdvice => {
                    w.s.referrals
                        .triage(r.id, "returned_with_advice", "Mr R", None, &sys())
                        .await
                        .map(|_| ())
                }
                St::Redirected => {
                    w.s.referrals
                        .triage(r.id, "redirected", "Mr R", Some(&other), &sys())
                        .await
                        .map(|_| ())
                }
                St::Received => unreachable!(),
            };
            assert_eq!(
                done.is_ok(),
                is_legal_move(*from, *to),
                "{from} to {to}: the table says {}, the operation said {:?}",
                is_legal_move(*from, *to),
                done.err()
            );
        }
    }
}

/// FR-106, FR-107 (AUD-7): slots that cannot be taken do not count towards how far the search looks, whether
/// they are held for someone else, clash with the patient, or their room is busy.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn more_ineligible_slots_than_one_search_do_not_hide_a_later_free_one() {
    use patient_administration_system::db::repositories::schedule::ScheduleRepository;
    use patient_administration_system::models::schedule::{Schedule, ScheduleOwner};
    let w = world().await;
    let room = Uuid::new_v4();
    let make = async |service: &str| {
        ScheduleRepository::create(
            &w.s.db,
            &Schedule::new(ScheduleOwner::Room(room), service.into()),
        )
        .await
        .unwrap()
        .id
    };
    let (offered, same_room) = (make(&w.service).await, make("same-room-other-work").await);
    let start = Timestamp::now() + SignedDuration::from_hours(24 * 30);
    let slot = async |schedule: Uuid, hour: i64, hours: i64| {
        let from = start + SignedDuration::from_hours(hour);
        SlotRepository::create(
            &w.s.db,
            &Slot::new(schedule, from, from + SignedDuration::from_hours(hours)),
        )
        .await
        .unwrap()
        .id
    };
    let mut slots = Vec::new();
    for hour in 0..31 {
        slots.push(slot(offered, hour, 1).await);
    }
    // The first ten are held for someone else.
    for id in &slots[..10] {
        w.s.db
            .run(Stmt::new(
                "INSERT INTO slot_proposals (id, slot_id, person_id, status, expires_at, held_at) \
                 VALUES ($1, $2, $3, 'held', now() + interval '1 hour', now())",
                [Uuid::new_v4().into(), (*id).into(), Uuid::new_v4().into()],
            ))
            .await
            .unwrap();
    }
    // The patient is elsewhere during the next ten, and the room is in other use during the ten after.
    let person = Uuid::new_v4();
    let elsewhere = common::new_schedule_for(&w.s.db, "elsewhere").await.id;
    let busy = slot(elsewhere, 10, 10).await;
    w.s.scheduling
        .book_slot(busy, person, &sys())
        .await
        .unwrap();
    let in_use = slot(same_room, 20, 10).await;
    w.s.scheduling
        .book_slot(in_use, Uuid::new_v4(), &sys())
        .await
        .unwrap();

    let (r, _) =
        w.s.referrals
            .create(
                new(&w, person, Some(&format!("U{}", Uuid::new_v4().simple()))),
                &sys(),
            )
            .await
            .unwrap();
    let booked =
        w.s.referrals
            .book_first_available(r.id, &sys())
            .await
            .unwrap();
    assert_eq!(booked.appointment.slot_id, Some(slots[30]));
}

/// FR-108 (AUD-5a): the plain waiting-list route takes a referral only when it is this patient's and still
/// open to listing, and marks it listed.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_plain_waiting_list_route_checks_the_referral_it_names() {
    use patient_administration_system::Error;
    let w = world().await;
    let person = Uuid::new_v4();
    let referred = async || {
        w.s.referrals
            .create(
                new(&w, person, Some(&format!("U{}", Uuid::new_v4().simple()))),
                &sys(),
            )
            .await
            .unwrap()
            .0
            .id
    };
    let add = async |referral: Uuid, who: Uuid| {
        w.s.waitlist
            .add(
                Some(referral),
                who,
                w.service.clone(),
                Priority::Routine,
                &sys(),
            )
            .await
    };
    let open = referred().await;
    assert!(matches!(
        add(open, Uuid::new_v4()).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        add(Uuid::new_v4(), person).await,
        Err(Error::NotFound(_))
    ));
    add(open, person).await.unwrap();
    assert_eq!(
        w.s.referrals.get(open).await.unwrap().status.as_str(),
        "waitlisted"
    );
    assert!(matches!(add(open, person).await, Err(Error::Conflict(_))));
    let closed = referred().await;
    w.s.referrals.close(closed, None, &sys()).await.unwrap();
    assert!(matches!(add(closed, person).await, Err(Error::Conflict(_))));
}
