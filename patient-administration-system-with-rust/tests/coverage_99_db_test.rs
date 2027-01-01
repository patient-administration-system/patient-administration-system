//! Targeted PostgreSQL integration tests for edge cases and uncovered service/handler branches.
//!
//! Needs PostgreSQL: `DATABASE_URL=... cargo test --test main coverage_99_db_test:: -- --ignored --test-threads=1`.

use crate::common;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::fhir;
use patient_administration_system::api::rest::{AppState, router};
use patient_administration_system::clinic_templates::{Line, TemplateService, VersionInput};
use patient_administration_system::communication::CommunicationService;
use patient_administration_system::db::repositories::admission::AdmissionRepository;
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::bed::BedRepository;
use patient_administration_system::db::repositories::encounter::EncounterRepository;
use patient_administration_system::db::repositories::facility::{
    FacilityRepository, RoomRepository, WardRepository,
};
use patient_administration_system::db::repositories::letter::LetterRepository;
use patient_administration_system::db::repositories::outbox::OutboxRepository;
use patient_administration_system::db::repositories::schedule::ScheduleRepository;
use patient_administration_system::db::repositories::slot::SlotRepository;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::group_sessions::GroupSessionService;
use patient_administration_system::inbound::{InboundService, InboundText, TextOutcome};
use patient_administration_system::list_validation::{ListValidationService, NewCampaign};
use patient_administration_system::models::Address;
use patient_administration_system::models::appointment::{Appointment, CancelledBy};
use patient_administration_system::models::appointment_series::{
    Frequency, RecurrenceEnd, RecurrenceRule,
};
use patient_administration_system::models::communication::{
    DeliveryChannel, GeneratedLetter, LetterStatus, LetterTemplate,
};
use patient_administration_system::models::encounter::{
    Encounter, EncounterClass, EncounterStatus,
};
use patient_administration_system::models::facility::{Bed, BedStatus, Facility, Room, Ward};
use patient_administration_system::models::schedule::{Schedule, ScheduleOwner, Slot};
use patient_administration_system::rebooking::RebookService;
use patient_administration_system::referrals::{NewReferral, ReferralService};
use patient_administration_system::reply_links::{LinkAction, ReplyLinks};
use patient_administration_system::scheduling::CancelDetails;
use patient_administration_system::scheduling::ihe::FindQuery;
use patient_administration_system::scheduling::series::{CreateSeriesInput, SeriesService};
use patient_administration_system::standby::{StandbyInput, StandbyService};
use patient_administration_system::streaming::dispatcher::tick_with_limit;
use patient_administration_system::streaming::{DomainEvent, EventPublisher};
use patient_administration_system::subscriptions::SubscriptionService;
use patient_administration_system::suspicions::{Amendment, NewSuspicion, SuspicionService};
use patient_administration_system::transport::{LoggingTransportClient, TransportService};
use patient_administration_system::triage::TriageService;
use patient_administration_system::upstream::{
    PersonClient, PersonCreate, StubPersonClient, UserContext as UpstreamUserContext,
};
use patient_administration_system::waitlist::WaitlistService;
use patient_administration_system::waits::WaitsService;
use patient_administration_system::work_queue::WorkQueueService;
use patient_administration_system::writeback::WriteBackService;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

async fn call_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut req = Request::builder().method(method).uri(uri);
    let b = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(b).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn call_hl7(app: &axum::Router, uri: &str, body: &str) -> (StatusCode, String) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "text/plain")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn make_ward_room_beds(state: &AppState, tag: &str) -> (Ward, Room, Bed, Bed) {
    let fac = FacilityRepository::create(
        &state.db,
        &Facility::new(
            format!("F-{tag}"),
            format!("FC-{tag}"),
            Address {
                use_type: None,
                line1: Some("1 Hospital Way".into()),
                line2: None,
                city: Some("Cardiff".into()),
                state: None,
                postal_code: Some("CF14 4XW".into()),
                country: Some("GB".into()),
            },
        ),
    )
    .await
    .unwrap();
    let ward = WardRepository::create(
        &state.db,
        &Ward::new(fac.id, format!("W-{tag}"), format!("WC-{tag}"), 10),
    )
    .await
    .unwrap();
    let room = RoomRepository::create(
        &state.db,
        &Room::new(ward.id, format!("R-{tag}"), format!("RC-{tag}")),
    )
    .await
    .unwrap();
    let b1 = BedRepository::create(
        &state.db,
        &Bed::new(room.id, format!("B1-{tag}"), format!("BC1-{tag}")),
    )
    .await
    .unwrap();
    let b2 = BedRepository::create(
        &state.db,
        &Bed::new(room.id, format!("B2-{tag}"), format!("BC2-{tag}")),
    )
    .await
    .unwrap();
    (ward, room, b1, b2)
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn fhir_reads_schedule_slot_updates_and_enquiry_letters() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone()).merge(fhir::routes::router(state.clone()));
    let ctx = UserContext::system();

    let sched = common::new_schedule(&state.db).await;
    let slot = common::free_slot(&state.db, sched.id, 10).await;

    let (st, v) = call_json(&app, "GET", &format!("/fhir/Schedule/{}", sched.id), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");

    let (_, _, bed, _) =
        make_ward_room_beds(&state, &Uuid::new_v4().simple().to_string()[..8]).await;
    let (st, v) = call_json(&app, "GET", &format!("/fhir/Location/{}", bed.id), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");

    // PUT /fhir/Schedule/{id} + PUT /fhir/Slot/{id}
    let (st, v) = call_json(
        &app,
        "PUT",
        &format!("/fhir/Schedule/{}", sched.id),
        Some(serde_json::json!({
            "resourceType": "Schedule",
            "id": sched.id,
            "active": true,
            "serviceType": [{ "text": "cardiology-updated" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");

    let (st, v) = call_json(
        &app,
        "PUT",
        &format!("/fhir/Slot/{}", slot.id),
        Some(serde_json::json!({
            "resourceType": "Slot",
            "id": slot.id,
            "schedule": { "reference": format!("Schedule/{}", sched.id) },
            "status": "busy-unavailable",
            "start": slot.start_datetime.to_string(),
            "end": slot.end_datetime.to_string()
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");

    // Active and ended FHIR subscriptions -> GET /fhir/Subscription exercises both statuses.
    let subs = SubscriptionService::new(state.db.clone());
    let active_sub = subs
        .create(
            "appointment",
            "https://example.invalid/fhir-hook-a",
            None,
            "Admin A",
            &ctx,
        )
        .await
        .unwrap();
    let ended_sub = subs
        .create(
            "appointment",
            "https://example.invalid/fhir-hook-b",
            None,
            "Admin A",
            &ctx,
        )
        .await
        .unwrap();
    subs.end(ended_sub.id, &ctx).await.unwrap();
    let (st, bundle) = call_json(&app, "GET", "/fhir/Subscription", None).await;
    assert_eq!(st, StatusCode::OK, "{bundle}");
    let entries = bundle["entry"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["resource"]["id"] == active_sub.id.to_string()
                && e["resource"]["status"] == "active")
    );
    assert!(entries.iter().any(
        |e| e["resource"]["id"] == ended_sub.id.to_string() && e["resource"]["status"] == "off"
    ));

    // Enquiry with a generated letter exercises LetterSummary mapping in enquiry/mod.rs.
    let person = Uuid::new_v4();
    let tpl = LetterRepository::create_template(
        &state.db,
        &LetterTemplate::new(
            format!("enq-{}", &Uuid::new_v4().simple().to_string()[..8]),
            "Clinic letter".into(),
            "Hello".into(),
        ),
    )
    .await
    .unwrap();
    let letter = GeneratedLetter {
        id: Uuid::new_v4(),
        template_id: tpl.id,
        person_id: person,
        appointment_id: None,
        channel: DeliveryChannel::Print,
        rendered_subject: "Clinic letter".into(),
        rendered_body: "Your appointment details".into(),
        status: LetterStatus::Pending,
        sent_at: None,
        created_at: Timestamp::now(),
        updated_at: Timestamp::now(),
        trigger: "manual".into(),
        trigger_ref: None,
        locale: Some("en-gb".into()),
    };
    LetterRepository::create_generated_letter(&state.db, &letter)
        .await
        .unwrap();
    let (st, enq) = call_json(
        &app,
        "GET",
        &format!("/api/patients/{person}/enquiry"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{enq}");
    assert_eq!(enq["data"]["letters"].as_array().unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn adt_movements_discharge_reservations_and_admission_repo_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let (_, _, b1, b2) = make_ward_room_beds(&state, tag).await;
    let person = Uuid::new_v4();

    // Repository edge cases for unknown/empty ids.
    assert!(
        AdmissionRepository::list_by_patient(&state.db, person)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        AdmissionRepository::find_most_recently_discharged_for_patient(&state.db, person)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        AdmissionRepository::release_bed_assignment(&state.db, Uuid::new_v4())
            .await
            .is_err()
    );
    assert!(
        AdmissionRepository::lock_and_bump_if_current(&state.db, Uuid::new_v4(), None)
            .await
            .is_err()
    );

    // Admit, transfer to unknown bed -> error; transfer to b2 -> ok.
    let res = state.adt.admit(person, b1.id, &ctx).await.unwrap();
    let adm_id = res.admission.id;
    assert!(
        !AdmissionRepository::list_by_patient(&state.db, person)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        AdmissionRepository::find_most_recently_discharged_for_patient(&state.db, person)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        state
            .adt
            .transfer(adm_id, Uuid::new_v4(), &ctx)
            .await
            .is_err()
    );
    state.adt.transfer(adm_id, b2.id, &ctx).await.unwrap();

    // Cancel transfer fails when origin bed is OutOfService.
    BedRepository::set_status_unchecked(&state.db, b1.id, BedStatus::OutOfService)
        .await
        .unwrap();
    assert!(state.adt.cancel_transfer(adm_id, None, &ctx).await.is_err());
    BedRepository::set_status_unchecked(&state.db, b1.id, BedStatus::Available)
        .await
        .unwrap();

    // Cancel discharge before discharge fails.
    assert!(state.adt.cancel_discharge(adm_id, &ctx).await.is_err());

    // Discharge, then cancel_discharge fails when bed is OutOfService, succeeds when Cleaning.
    state.adt.discharge(adm_id, &ctx).await.unwrap();
    BedRepository::set_status_unchecked(&state.db, b2.id, BedStatus::OutOfService)
        .await
        .unwrap();
    assert!(state.adt.cancel_discharge(adm_id, &ctx).await.is_err());
    BedRepository::set_status_unchecked(&state.db, b2.id, BedStatus::Cleaning)
        .await
        .unwrap();
    state.adt.cancel_discharge(adm_id, &ctx).await.unwrap();

    // Cancel transfer with no active bed assignment fails.
    let active = AdmissionRepository::find_active_by_encounter(&state.db, res.encounter.id)
        .await
        .unwrap()
        .unwrap();
    AdmissionRepository::release_bed_assignment(&state.db, active.id)
        .await
        .unwrap();
    assert!(state.adt.cancel_transfer(adm_id, None, &ctx).await.is_err());

    // Cancel pre-admit on a patient with no planned encounter fails.
    assert!(
        state
            .adt
            .cancel_pre_admit(Uuid::new_v4(), Uuid::new_v4(), None, &ctx)
            .await
            .is_err()
    );

    // Expired bed reservation whose bed is no longer Reserved closes reservation without changing bed.
    let (_, _, b3, _) =
        make_ward_room_beds(&state, &Uuid::new_v4().simple().to_string()[..8]).await;
    let p2 = Uuid::new_v4();
    let _enc = state
        .adt
        .pre_admit_held(p2, b3.id, None, Some(30), &ctx)
        .await
        .unwrap();
    BedRepository::set_status_unchecked(&state.db, b3.id, BedStatus::OutOfService)
        .await
        .unwrap();
    let released = state
        .adt
        .release_expired_holds(Timestamp::now() + SignedDuration::from_hours(2))
        .await
        .unwrap();
    assert!(released >= 1);
    let b3_after = BedRepository::find_by_id(&state.db, b3.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b3_after.status, BedStatus::OutOfService);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn suspicions_amend_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let person = Uuid::new_v4();
    let svc = format!("cardio-{}", &Uuid::new_v4().simple().to_string()[..8]);

    let waitlist = Arc::new(WaitlistService::new(
        state.db.clone(),
        state.publisher.clone(),
    ));
    let referrals = ReferralService::new(state.db.clone(), waitlist);
    let (referral, _) = referrals
        .create(
            NewReferral {
                person_id: person,
                referring_worker_id: None,
                target_service: svc.clone(),
                reason: Some("red flag".into()),
                source: "gp".into(),
                external_ref: None,
                received_at: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    let profile = Arc::new(patient_administration_system::suspicions::Profile::from_env());
    let suspicions = SuspicionService::new(state.db.clone(), profile.clone());
    let first_cond = &profile.conditions[0];
    let today = Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    let susp = suspicions
        .record(
            referral.id,
            NewSuspicion {
                condition: first_cond.code.clone(),
                subtype: first_cond
                    .subtypes
                    .as_ref()
                    .and_then(|s| s.codes.first().map(|c| c.code.clone())),
                subtype_scheme: first_cond.subtypes.as_ref().map(|s| s.scheme.clone()),
                unique_pathway_identifier: None,
                suspected_on: today,
                suspected_by: "Dr Jones".into(),
                recorded_by: "Clerk A".into(),
            },
            &ctx,
        )
        .await
        .unwrap();

    // Stale expected timestamp -> 412 precondition failed.
    let stale = susp.updated_at - SignedDuration::from_secs(60);
    let err = suspicions
        .amend_if_unchanged(
            susp.id,
            Amendment {
                suspected_on: None,
                suspected_by: Some("Dr Smith".into()),
                subtype: None,
                subtype_scheme: None,
                reason: "fix clinician".into(),
                amended_by: "Clerk B".into(),
            },
            Some(stale),
            &ctx,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("changed"), "{err}");

    // Wrong subtype_scheme -> validation error.
    if let Some(sub) = first_cond.subtypes.as_ref()
        && let Some(code) = sub.codes.first()
    {
        assert!(
            suspicions
                .amend_if_unchanged(
                    susp.id,
                    Amendment {
                        suspected_on: None,
                        suspected_by: None,
                        subtype: Some(code.code.clone()),
                        subtype_scheme: Some("wrong-scheme".into()),
                        reason: "bad scheme".into(),
                        amended_by: "Clerk B".into(),
                    },
                    None,
                    &ctx,
                )
                .await
                .is_err()
        );
    }

    // Mismatched profile stored on row -> validation error when amending subtype.
    state
        .db
        .run(Stmt::new(
            "UPDATE suspected_conditions SET profile = 'other_profile' WHERE id = $1",
            [susp.id.into()],
        ))
        .await
        .unwrap();
    assert!(
        suspicions
            .amend_if_unchanged(
                susp.id,
                Amendment {
                    suspected_on: None,
                    suspected_by: None,
                    subtype: Some("C34".into()),
                    subtype_scheme: None,
                    reason: "profile mismatch".into(),
                    amended_by: "Clerk B".into(),
                },
                None,
                &ctx,
            )
            .await
            .is_err()
    );

    // Stop suspicion -> amending stopped suspicion fails.
    suspicions
        .stop_if_unchanged(susp.id, "downgraded", today, "Dr Jones", None, &ctx)
        .await
        .unwrap();
    assert!(
        suspicions
            .amend_if_unchanged(
                susp.id,
                Amendment {
                    suspected_on: None,
                    suspected_by: Some("Dr New".into()),
                    subtype: None,
                    subtype_scheme: None,
                    reason: "after stop".into(),
                    amended_by: "Clerk B".into(),
                },
                None,
                &ctx,
            )
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn list_validation_steps_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let person = Uuid::new_v4();
    let svc = format!("lv-{}", &Uuid::new_v4().simple().to_string()[..8]);

    // List validation steps: double mark_asked, record_answer & letter_sent on decided item.
    use patient_administration_system::db::repositories::rtt::RttRepository;
    use patient_administration_system::models::rtt::{RTTClockEvent, RTTPathway};
    let waits = Arc::new(WaitsService::new(state.db.clone()));
    let lv = ListValidationService::new(state.db.clone(), waits);
    let old_start = Timestamp::now() - SignedDuration::from_hours(24 * 120);
    let mut pathway = RTTPathway::new(person, svc.clone(), 18);
    pathway.started_at = old_start;
    RttRepository::create_pathway(&state.db, &pathway)
        .await
        .unwrap();
    let mut start_ev = RTTClockEvent::started(pathway.id);
    start_ev.event_at = old_start;
    RttRepository::create_event(&state.db, &start_ev)
        .await
        .unwrap();
    let camp = lv
        .start(
            NewCampaign {
                name: format!("Camp-{svc}"),
                started_by: "Lead Nurse".into(),
                service_type: Some(svc),
                min_weeks: Some(1),
                limit: 10,
                reply_in_days: 7,
                final_wait_days: 7,
            },
            &ctx,
        )
        .await
        .unwrap();
    let items = lv.items(camp.id, None, None, 50).await.unwrap();
    let item = &items[0];
    lv.mark_asked(camp.id, item.id, "Clerk A", "sms", &ctx)
        .await
        .unwrap();
    assert!(
        lv.mark_asked(camp.id, item.id, "Clerk A", "sms", &ctx)
            .await
            .is_err()
    );
    assert!(
        lv.letter_sent(camp.id, item.id, "Clerk A", None, &ctx)
            .await
            .is_err()
    );
    lv.record_answer(camp.id, item.id, "still_needed", "Clerk A", &ctx)
        .await
        .unwrap();
    assert!(
        lv.letter_sent(camp.id, item.id, "Clerk A", None, &ctx)
            .await
            .is_err()
    );
    lv.decide(camp.id, item.id, "keep", "Dr Evans", Some("needed"), &ctx)
        .await
        .unwrap();
    assert!(
        lv.record_answer(camp.id, item.id, "still_needed", "Clerk A", &ctx)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn scheduling_cancelling_ihe_series_and_group_sessions_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let sched = common::new_schedule(&state.db).await;
    let s1 = common::free_slot(&state.db, sched.id, 12).await;
    let s2 = common::free_slot(&state.db, sched.id, 13).await;
    let person = Uuid::new_v4();

    // Book s1, test rebook errors (unknown appt, same slot, unknown target slot, cancelled appt).
    let appt = state
        .scheduling
        .book_slot(s1.id, person, &ctx)
        .await
        .unwrap();
    assert!(
        state
            .scheduling
            .rebook(Uuid::new_v4(), s2.id, &ctx)
            .await
            .is_err()
    );
    assert!(state.scheduling.rebook(appt.id, s1.id, &ctx).await.is_err());
    assert!(
        state
            .scheduling
            .rebook(appt.id, Uuid::new_v4(), &ctx)
            .await
            .is_err()
    );
    state
        .scheduling
        .cancel_with(
            appt.id,
            CancelDetails {
                cancelled_by: CancelledBy::Patient,
                barrier_code: None,
                legacy_reason: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    assert!(state.scheduling.rebook(appt.id, s2.id, &ctx).await.is_err());

    // SeriesService::create overlap rollback.
    let series_svc = SeriesService::new(state.db.clone(), state.publisher.clone());
    let start = Timestamp::now() + SignedDuration::from_hours(24 * 20);
    let existing = Appointment::new(person, start, start + SignedDuration::from_mins(30));
    AppointmentRepository::create(&state.db, &existing)
        .await
        .unwrap();
    assert!(
        series_svc
            .create(
                CreateSeriesInput {
                    person_id: person,
                    worker_id: None,
                    service_type: "physio".into(),
                    start_datetime: start,
                    duration_minutes: 30,
                    rule: RecurrenceRule {
                        frequency: Frequency::Weekly,
                        interval: 1,
                        end: RecurrenceEnd::Count { count: 2 },
                        by_weekday: None,
                    },
                    reason: None,
                },
                &ctx,
            )
            .await
            .is_err()
    );

    // IHE slot proposals: hold_proposal (idempotent re-hold, held by another, expired proposal).
    let s3 = common::free_slot(&state.db, sched.id, 15).await;
    let now = Timestamp::now();
    let props = state
        .scheduling
        .find_proposals(
            &FindQuery {
                patient: person,
                start: s3.start_datetime - SignedDuration::from_mins(5),
                end: s3.end_datetime + SignedDuration::from_mins(5),
                practitioner: None,
                location: None,
                count: 5,
            },
            now,
            &ctx,
        )
        .await
        .unwrap();
    let p = &props[0];
    // Another patient is offered the same slot before the first holds it.
    let props2 = state
        .scheduling
        .find_proposals(
            &FindQuery {
                patient: Uuid::new_v4(),
                start: s3.start_datetime - SignedDuration::from_mins(5),
                end: s3.end_datetime + SignedDuration::from_mins(5),
                practitioner: None,
                location: None,
                count: 5,
            },
            now,
            &ctx,
        )
        .await
        .unwrap();
    let other = props2
        .iter()
        .find(|q| q.slot_id == p.slot_id)
        .expect("the free slot is offered to another patient too");
    let held = state
        .scheduling
        .hold_proposal(p.id, now, SignedDuration::from_mins(10), &ctx)
        .await
        .unwrap();
    // Holding it again is idempotent.
    let reheld = state
        .scheduling
        .hold_proposal(held.id, now, SignedDuration::from_mins(10), &ctx);
    assert_eq!(reheld.await.unwrap().id, held.id);

    // The slot is now held by the first patient: the other's proposal for it cannot be held or booked.
    assert!(
        state
            .scheduling
            .hold_proposal(other.id, now, SignedDuration::from_mins(10), &ctx)
            .await
            .is_err()
    );
    let future = now + SignedDuration::from_hours(2);
    assert!(
        state
            .scheduling
            .book_proposal(other.id, None, future, &ctx)
            .await
            .is_err()
    );

    // GroupSessionService::set_capacity: unknown slot and past slot.
    let gs = GroupSessionService::new(state.db.clone());
    assert!(
        gs.set_capacity(Uuid::new_v4(), 4, "Mgr", &ctx)
            .await
            .is_err()
    );
    let past_start = Timestamp::now() - SignedDuration::from_hours(48);
    let past_slot = SlotRepository::create(
        &state.db,
        &Slot::new(
            sched.id,
            past_start,
            past_start + SignedDuration::from_mins(30),
        ),
    )
    .await
    .unwrap();
    assert!(gs.set_capacity(past_slot.id, 4, "Mgr", &ctx).await.is_err());
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn clinic_templates_dst_work_queue_interpreter_and_triage_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let ctx = UserContext::system();
    let sched = common::new_schedule(&state.db).await;

    // TemplateService: unknown schedule/template/version + UK DST spring-forward gap (2027-03-28 01:30).
    let ts = TemplateService::new(state.db.clone());
    assert!(ts.create(Uuid::new_v4(), "AM", "Lead", &ctx).await.is_err());
    let tid = ts
        .create(sched.id, "DST Clinic", "Lead", &ctx)
        .await
        .unwrap();
    let version_in = VersionInput {
        weekday: 7,
        start_time: jiff::civil::time(1, 30, 0, 0),
        slot_minutes: 30,
        effective_from: jiff::civil::date(2027, 3, 1),
        lines: vec![Line {
            slot_type: "new".into(),
            slots: 1,
            ring_fenced: false,
        }],
        proposed_by: "Proposer A".into(),
    };
    let now = jiff::civil::date(2027, 2, 1)
        .at(12, 0, 0, 0)
        .in_tz("UTC")
        .unwrap()
        .timestamp();
    assert!(
        ts.propose(Uuid::new_v4(), &version_in, now, &ctx)
            .await
            .is_err()
    );
    let ver = ts.propose(tid, &version_in, now, &ctx).await.unwrap();
    assert!(ts.approve(tid, 99, "Approver B", now, &ctx).await.is_err());
    ts.approve(tid, ver, "Approver B", now, &ctx).await.unwrap();
    assert!(
        ts.generate(
            Uuid::new_v4(),
            jiff::civil::date(2027, 3, 28),
            jiff::civil::date(2027, 3, 28),
            "Clerk",
            now,
            &ctx,
        )
        .await
        .is_err()
    );
    let gen_out = ts
        .generate(
            tid,
            jiff::civil::date(2027, 3, 28),
            jiff::civil::date(2027, 3, 28),
            "Clerk",
            now,
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(gen_out.days_skipped_clock_change, 1);

    // WorkQueueService: sync & POST /api/work-queues/operations/next with x-user-id header.
    let wq = WorkQueueService::new(state.db.clone());
    let _ = wq.sync(Timestamp::now()).await.unwrap();
    let req = Request::builder()
        .method("POST")
        .uri("/api/work-queues/operations/next")
        .header("x-user-id", "Clerk C")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert!(matches!(
        resp.status(),
        StatusCode::OK | StatusCode::NOT_FOUND
    ));

    // TriageService: unknown encounter and cancelled emergency encounter.
    let triage = TriageService::new(state.db.clone());
    let t_now = Timestamp::now();
    assert!(
        triage
            .record(
                Uuid::new_v4(),
                "mts",
                None,
                "3",
                None,
                "Nurse A",
                t_now,
                t_now,
                &ctx
            )
            .await
            .is_err()
    );
    let mut enc = Encounter::new(Uuid::new_v4(), EncounterClass::Emergency);
    enc.status = EncounterStatus::Cancelled;
    EncounterRepository::create(&state.db, &enc).await.unwrap();
    assert!(
        triage
            .record(
                enc.id, "mts", None, "3", None, "Nurse A", t_now, t_now, &ctx
            )
            .await
            .is_err()
    );
}

struct RejectPublisher;
#[async_trait]
impl EventPublisher for RejectPublisher {
    async fn publish(&self, _event: DomainEvent) -> patient_administration_system::Result<()> {
        Err(patient_administration_system::Error::DeliveryRejected(
            "400 bad".into(),
        ))
    }
}

struct DeferPublisher;
#[async_trait]
impl EventPublisher for DeferPublisher {
    async fn publish(&self, _event: DomainEvent) -> patient_administration_system::Result<()> {
        Err(patient_administration_system::Error::DeliveryDeferred {
            message: "503 busy".into(),
            retry_after_secs: Some(1),
        })
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn streaming_dispatcher_idempotency_and_hl7v2_edge_cases() {
    let stub = Arc::new(StubPersonClient::new());
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let app = router(state.clone());

    // Outbox dispatcher: DeliveryRejected -> immediate dead-letter; DeliveryDeferred -> retry & dead-letter.
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let payload = serde_json::json!({ "probe": Uuid::new_v4() });
    OutboxRepository::publish(&state.db, "CoverageProbeRejected", &payload)
        .await
        .unwrap();
    let reject: Arc<dyn EventPublisher> = Arc::new(RejectPublisher);
    let _ = tick_with_limit(&state.db, &reject, 3, 200).await.unwrap();

    OutboxRepository::publish(&state.db, "CoverageProbeDeferred", &payload)
        .await
        .unwrap();
    let defer: Arc<dyn EventPublisher> = Arc::new(DeferPublisher);
    let _ = tick_with_limit(&state.db, &defer, 2, 200).await.unwrap();

    // HL7v2 MFN^M05: MAD without bed_name (falls back to bed_code), MUP with bed_name, unsupported code.
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let (_, room, _, _) = make_ward_room_beds(&state, tag).await;
    let bed_code = format!("M05-{tag}");
    let mad = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||MFN^M05|M1-{tag}|P|2.5\r\
         MFI|LOC||UPD|||NE\r\
         MFE|MAD|||{bed_code}\r\
         LOC|^{}^{bed_code}\r",
        room.code
    );
    let (st, ack) = call_hl7(&app, "/api/hl7/v2/mfn-location", &mad).await;
    assert_eq!(st, StatusCode::OK, "{ack}");
    assert!(ack.contains("MSA|AA|"), "{ack}");

    let mup = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120100||MFN^M05|M2-{tag}|P|2.5\r\
         MFI|LOC||UPD|||NE\r\
         MFE|MUP|||{bed_code}\r\
         LOC|^{}^{bed_code}|Renamed Bed\r",
        room.code
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/mfn-location", &mup).await;
    assert!(ack.contains("MSA|AA|"), "{ack}");

    let bad_mfn = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120200||MFN^M05|M3-{tag}|P|2.5\r\
         MFI|LOC||UPD|||NE\r\
         MFE|MZZ|||{bed_code}\r\
         LOC|^{}^{bed_code}\r",
        room.code
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/mfn-location", &bad_mfn).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");

    // HL7v2 ADT^A04 without PV1 (Outpatient) and with PV1|1|E (Emergency).
    let a04_out = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120300||ADT^A04|A4A-{tag}|P|2.5\r\
         PID|1||MRN-{tag}^^^HOSP||Jones^Ceri||19900101|F\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/register", &a04_out).await;
    assert!(ack.contains("MSA|AA|"), "{ack}");

    let a04_em = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120400||ADT^A04|A4E-{tag}|P|2.5\r\
         PID|1||MRN-{tag}^^^HOSP||Jones^Ceri||19900101|F\r\
         PV1|1|E\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/register", &a04_em).await;
    assert!(ack.contains("MSA|AA|"), "{ack}");

    // HL7v2 SIU^S13 unknown appointment -> AE.
    let s13 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120500||SIU^S13|S13-{tag}|P|2.5\r\
         SCH||{}|||||||30|min|^^^20270601100000\r\
         PID|1||MRN-{tag}^^^HOSP||Jones^Ceri||19900101|F\r",
        Uuid::new_v4()
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/schedule-reschedule", &s13).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn backfill_reply_links_inbound_transport_and_merges_edge_cases() {
    let stub = Arc::new(StubPersonClient::new());
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let ctx = UserContext::system();
    let svc_name = format!("bf-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let sched = common::new_schedule_for(&state.db, &svc_name).await;
    let slot = common::free_slot(&state.db, sched.id, 14).await;
    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();

    // Standby + cancellation release.
    let standby = StandbyService::new(state.db.clone(), state.scheduling.clone());
    standby
        .add(
            StandbyInput {
                person_id: p2,
                service_type: svc_name.clone(),
                short_notice_ok: true,
                language: Some("en-gb".into()),
                needs_transport: false,
                phone_only: false,
            },
            &ctx,
        )
        .await
        .unwrap();
    let appt = state.scheduling.book_slot(slot.id, p1, &ctx).await.unwrap();
    state
        .scheduling
        .cancel_with(
            appt.id,
            CancelDetails {
                cancelled_by: CancelledBy::Patient,
                barrier_code: None,
                legacy_reason: None,
            },
            &ctx,
        )
        .await
        .unwrap();

    // Reply links: choose without standing offer -> conflict; when no free alternatives exist, Reschedule -> RescheduleRequested.
    SlotRepository::update_status(
        &state.db,
        slot.id,
        patient_administration_system::models::schedule::SlotStatus::Busy,
    )
    .await
    .unwrap();
    let slot2 = common::free_slot(&state.db, sched.id, 16).await;
    let appt2 = state
        .scheduling
        .book_slot(slot2.id, p1, &ctx)
        .await
        .unwrap();
    let wb = Arc::new(WriteBackService::new(
        state.db.clone(),
        state.scheduling.clone(),
    ));
    let rebook = Arc::new(RebookService::new(
        state.db.clone(),
        state.scheduling.clone(),
    ));
    let rl = ReplyLinks::new(state.db.clone(), wb.clone(), rebook);
    let exp = Timestamp::now() + SignedDuration::from_hours(24);
    let token = patient_administration_system::reply_links::mint(&state.db, appt2.id, p1, exp)
        .await
        .unwrap();
    assert!(rl.choose(&token, slot.id, &ctx).await.is_err());
    let out = rl
        .act(&token, LinkAction::Reschedule, false, &ctx)
        .await
        .unwrap();
    assert_eq!(out.status.as_str(), "reschedule_requested");
    assert!(
        rl.act(&token, LinkAction::Confirm, false, &ctx)
            .await
            .is_err()
    );

    // InboundService: duplicate message_id returns duplicate=true; unknown number returns Unmatched.
    let inbound = InboundService::new(state.db.clone(), wb);
    let msg_id = format!("inb-{}", Uuid::new_v4());
    let text = InboundText {
        message_id: msg_id,
        from: "+447700999888".into(),
        body: "YES".into(),
        carrier: Some("test".into()),
        channel: Some("sms".into()),
        received_at: Some(Timestamp::now()),
    };
    let r1 = inbound.handle(text.clone(), &ctx).await.unwrap();
    assert_eq!(r1.outcome, TextOutcome::Unmatched);
    assert!(!r1.duplicate);
    let r2 = inbound.handle(text, &ctx).await.unwrap();
    assert!(r2.duplicate);

    // TransportService: unknown appointment -> ok no-op; eligible + consented person -> booked!
    let transport = TransportService::new(state.db.clone(), Some(Arc::new(LoggingTransportClient)))
        .with_person_client(stub.clone());
    transport.on_confirmed(Uuid::new_v4()).await.unwrap();
    let up_ctx = UpstreamUserContext {
        user_id: Some("test".into()),
        user_ip: None,
        user_agent: None,
    };
    let rider = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "addresses": [{ "line": ["10 High Street"], "city": "Cardiff", "postal_code": "CF10 1AA" }]
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            &up_ctx,
        )
        .await
        .unwrap()
        .id;
    let slot3 = common::free_slot(&state.db, sched.id, 18).await;
    let appt3 = state
        .scheduling
        .book_slot(slot3.id, rider, &ctx)
        .await
        .unwrap();
    state
        .db
        .run(Stmt::new(
            "UPDATE appointments SET confirmed_at = now() WHERE id = $1",
            [appt3.id.into()],
        ))
        .await
        .unwrap();
    transport
        .set_eligible(rider, "Clerk", "mobility", &ctx)
        .await
        .unwrap();
    transport
        .record_consent(rider, "Clerk", "portal", &ctx)
        .await
        .unwrap();
    transport.on_confirmed(appt3.id).await.unwrap();
    let booking = transport
        .booking_for(appt3.id)
        .await
        .unwrap()
        .expect("booked");
    assert_eq!(booking.status.as_str(), "booked");

    // CommunicationService channel_ready + ScheduleRepository for worker merge target.
    let comm = CommunicationService::new(state.db.clone(), state.publisher.clone());
    assert!(!comm.channel_ready(DeliveryChannel::Sms));
    let worker_src = Uuid::new_v4();
    let worker_sched = Schedule::new(ScheduleOwner::Practitioner(worker_src), svc_name);
    ScheduleRepository::create(&state.db, &worker_sched)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn backfill_offers_and_idempotency_edge_cases() {
    use patient_administration_system::api::rest::idempotency;
    use patient_administration_system::backfill::{BackfillService, OfferState, OfferStatus};
    use patient_administration_system::models::schedule::SlotStatus;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let svc_name = format!("bf2-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let sched = common::new_schedule_for(&state.db, &svc_name).await;
    let slot = common::free_slot(&state.db, sched.id, 14).await;
    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();

    let standby = Arc::new(StandbyService::new(
        state.db.clone(),
        state.scheduling.clone(),
    ));
    standby
        .add(
            StandbyInput {
                person_id: p2,
                service_type: svc_name.clone(),
                short_notice_ok: true,
                language: Some("en-gb".into()),
                needs_transport: false,
                phone_only: false,
            },
            &ctx,
        )
        .await
        .unwrap();
    let appt = state.scheduling.book_slot(slot.id, p1, &ctx).await.unwrap();
    state
        .scheduling
        .cancel_with(
            appt.id,
            CancelDetails {
                cancelled_by: CancelledBy::Patient,
                barrier_code: None,
                legacy_reason: None,
            },
            &ctx,
        )
        .await
        .unwrap();

    let comm = Arc::new(CommunicationService::new(
        state.db.clone(),
        state.publisher.clone(),
    ));
    let bf = BackfillService::new(state.db.clone(), standby.clone(), comm)
        .with_link_base(Some("https://pas.example".into()));
    assert!(bf.info("nonexistent-token").await.is_err());

    let rel_row = state
        .db
        .one(Stmt::new(
            "SELECT id FROM slot_releases WHERE appointment_id = $1 ORDER BY released_at DESC LIMIT 1",
            [appt.id.into()],
        ))
        .await
        .unwrap()
        .expect("slot release recorded");
    use patient_administration_system::db::row::RowExt;
    let rel_id: Uuid = rel_row.col("id").unwrap();
    let (offer, token) = bf.offer_next(rel_id).await.unwrap().expect("offer made");
    let open_info = bf.info(&token).await.unwrap();
    assert_eq!(open_info.state, OfferState::Open);
    assert_eq!(open_info.actions, vec!["accept", "decline"]);

    // Make the slot busy so accepting the offer marks it missed and returns Gone.
    SlotRepository::update_status(&state.db, slot.id, SlotStatus::Busy)
        .await
        .unwrap();
    let outcome = bf.accept(&token, &ctx).await.unwrap();
    assert_eq!(outcome.status, OfferStatus::Gone);
    let gone_info = bf.info(&token).await.unwrap();
    assert_eq!(gone_info.state, OfferState::Gone);
    assert!(bf.accept(&token, &ctx).await.is_err());
    let _ = bf.notify(&offer, &token).await.unwrap();

    // Idempotency middleware: response body > 4 MiB releases key and returns 500.
    let big_router = axum::Router::new()
        .route(
            "/big",
            axum::routing::post(|| async { vec![b'x'; 4_500_000] }),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            idempotency::idempotency_middleware,
        ));
    let key = format!("big-{}", Uuid::new_v4());
    let req = Request::builder()
        .method("POST")
        .uri("/big")
        .header("idempotency-key", &key)
        .body(Body::empty())
        .unwrap();
    let resp = big_router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn billing_validation_and_conflict_edge_cases() {
    use patient_administration_system::billing::PostChargeInput;
    use patient_administration_system::models::billing::PaymentMethod;
    use patient_administration_system::models::{Iso4217, Money};
    use rust_decimal::Decimal;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let person = Uuid::new_v4();
    let gbp = Iso4217("GBP".into());
    let usd = Iso4217("USD".into());
    let money = |n: i64, c: &Iso4217| Money::new(Decimal::from(n), c.clone());
    let charge_in = |account_id: Uuid, amount: Money| PostChargeInput {
        account_id,
        code: "C1".into(),
        description: "Consult".into(),
        amount,
        encounter_id: None,
        appointment_id: None,
    };

    let acct = state
        .billing
        .open_account(person, gbp.clone(), &ctx)
        .await
        .unwrap();
    assert!(
        state
            .billing
            .open_account(person, gbp.clone(), &ctx)
            .await
            .is_err()
    );
    assert!(
        state
            .billing
            .post_charge(charge_in(Uuid::new_v4(), money(50, &gbp)), &ctx)
            .await
            .is_err()
    );
    assert!(
        state
            .billing
            .post_charge(charge_in(acct.id, money(50, &usd)), &ctx)
            .await
            .is_err()
    );

    let charge = state
        .billing
        .post_charge(charge_in(acct.id, money(50, &gbp)), &ctx)
        .await
        .unwrap();

    assert!(
        state
            .billing
            .finalize_invoice(acct.id, vec![], &ctx)
            .await
            .is_err()
    );
    assert!(
        state
            .billing
            .finalize_invoice(acct.id, vec![charge.id, charge.id], &ctx)
            .await
            .is_err()
    );
    assert!(
        state
            .billing
            .finalize_invoice(Uuid::new_v4(), vec![charge.id], &ctx)
            .await
            .is_err()
    );
    assert!(
        state
            .billing
            .finalize_invoice(acct.id, vec![Uuid::new_v4()], &ctx)
            .await
            .is_err()
    );
    let inv = state
        .billing
        .finalize_invoice(acct.id, vec![charge.id], &ctx)
        .await
        .unwrap();
    assert!(
        state
            .billing
            .finalize_invoice(acct.id, vec![charge.id], &ctx)
            .await
            .is_err()
    );

    assert!(
        state
            .billing
            .post_payment(inv.id, money(0, &gbp), PaymentMethod::Card, None, &ctx)
            .await
            .is_err()
    );
    assert!(
        state
            .billing
            .post_payment(inv.id, money(50, &usd), PaymentMethod::Card, None, &ctx)
            .await
            .is_err()
    );
    state
        .billing
        .post_payment(
            inv.id,
            money(50, &gbp),
            PaymentMethod::Card,
            Some("REF-1".into()),
            &ctx,
        )
        .await
        .unwrap();
    assert!(
        state
            .billing
            .post_payment(inv.id, money(10, &gbp), PaymentMethod::Card, None, &ctx)
            .await
            .is_err()
    );

    state.billing.close_account(acct.id, &ctx).await.unwrap();
    assert!(
        state
            .billing
            .post_charge(charge_in(acct.id, money(10, &gbp)), &ctx)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn worker_merge_schedules_and_siu_s13_edge_cases() {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;

    let stub = Arc::new(StubPersonClient::new());
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let app = router(state.clone());
    let ctx = UserContext::system();

    // Create a practitioner schedule owned by worker_src, then merge worker_src -> worker_dst via webhook.
    let worker_src = Uuid::new_v4();
    let worker_dst = Uuid::new_v4();
    let sched = Schedule::new(
        ScheduleOwner::Practitioner(worker_src),
        format!("wm-{}", &Uuid::new_v4().simple().to_string()[..8]),
    );
    ScheduleRepository::create(&state.db, &sched).await.unwrap();

    let secret = "coverage-worker-merge-secret";
    let prev = std::env::var("WORKER_SERVICE_WEBHOOK_SECRET").ok();
    // SAFETY: serialized DB test (--test-threads=1); restored before return.
    unsafe { std::env::set_var("WORKER_SERVICE_WEBHOOK_SECRET", secret) };
    let payload = serde_json::json!({
        "source_id": worker_src,
        "target_id": worker_dst,
        "event_id": Uuid::new_v4()
    })
    .to_string();
    let mut mac = <Hmac<Sha256>>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(payload.as_bytes());
    let sig_hex: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let req = Request::builder()
        .method("POST")
        .uri("/api/upstream/worker-merged")
        .header("content-type", "application/json")
        .header("x-upstream-signature", format!("sha256={sig_hex}"))
        .body(Body::from(payload))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    // SAFETY: restore.
    unsafe {
        match prev {
            Some(v) => std::env::set_var("WORKER_SERVICE_WEBHOOK_SECRET", v),
            None => std::env::remove_var("WORKER_SERVICE_WEBHOOK_SECRET"),
        }
    }
    assert_eq!(resp.status(), StatusCode::OK);

    // SIU^S13 edge cases: mismatch patient, terminal cancelled appointment, overlap with another appointment.
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let slot = common::free_slot(&state.db, sched.id, 22).await;
    let up_ctx = UpstreamUserContext {
        user_id: Some("test".into()),
        user_ip: None,
        user_agent: None,
    };
    let person_id = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "identifiers": [{ "system": "HOSP", "value": format!("S13MRN-{tag}") }],
                    "name": { "family": "Davies", "given": ["Rhys"] }
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            &up_ctx,
        )
        .await
        .unwrap()
        .id;

    // Book an appointment for a different person -> S13 rejects with patient mismatch.
    let other_appt = state
        .scheduling
        .book_slot(slot.id, Uuid::new_v4(), &ctx)
        .await
        .unwrap();
    let s13_mismatch = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120100||SIU^S13|S13M-{tag}|P|2.5\r\
         SCH||{}|||||||30|min|^^^20270601100000\r\
         PID|1||S13MRN-{tag}^^^HOSP||Davies^Rhys||19850505|M\r",
        other_appt.id
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/schedule-reschedule", &s13_mismatch).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");

    // Book + cancel appointment for person_id -> S13 rejects terminal appointment.
    let slot2 = common::free_slot(&state.db, sched.id, 23).await;
    let cancelled = state
        .scheduling
        .book_slot(slot2.id, person_id, &ctx)
        .await
        .unwrap();
    state
        .scheduling
        .cancel_with(
            cancelled.id,
            CancelDetails {
                cancelled_by: CancelledBy::Patient,
                barrier_code: None,
                legacy_reason: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    let s13_term = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120200||SIU^S13|S13T-{tag}|P|2.5\r\
         SCH||{}|||||||30|min|^^^20270602100000\r\
         PID|1||S13MRN-{tag}^^^HOSP||Davies^Rhys||19850505|M\r",
        cancelled.id
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/schedule-reschedule", &s13_term).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");

    // Book two appointments for person_id and try to reschedule one onto the other's time -> overlap AE.
    let s_a = common::free_slot(&state.db, sched.id, 24).await;
    let a1 = state
        .scheduling
        .book_slot(s_a.id, person_id, &ctx)
        .await
        .unwrap();
    let clash_start = jiff::civil::date(2027, 7, 10)
        .at(10, 0, 0, 0)
        .in_tz("UTC")
        .unwrap()
        .timestamp();
    let a2 = Appointment::new(
        person_id,
        clash_start,
        clash_start + SignedDuration::from_mins(30),
    );
    AppointmentRepository::create(&state.db, &a2).await.unwrap();
    let s13_overlap = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120300||SIU^S13|S13O-{tag}|P|2.5\r\
         SCH||{}|||||||30|min|^^^20270710100000+0000\r\
         PID|1||S13MRN-{tag}^^^HOSP||Davies^Rhys||19850505|M\r",
        a1.id
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/schedule-reschedule", &s13_overlap).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");
}
