//! Wave 4 PostgreSQL integration tests for remaining reachable production branches.
//!
//! Needs PostgreSQL: `DATABASE_URL=... cargo test --test main coverage_wave4_db_test:: -- --ignored --test-threads=1`.

use crate::common;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::{AppState, router};
use patient_administration_system::db::repositories::admission::AdmissionRepository;
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::bed::BedRepository;
use patient_administration_system::db::repositories::billing::BillingRepository;
use patient_administration_system::db::repositories::encounter::EncounterRepository;
use patient_administration_system::db::repositories::facility::{
    FacilityRepository, RoomRepository, WardRepository,
};
use patient_administration_system::db::repositories::letter::LetterRepository;
use patient_administration_system::db::repositories::outbox::OutboxRepository;
use patient_administration_system::db::repositories::slot::SlotRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::group_sessions::GroupSessionService;
use patient_administration_system::inbound::{InboundService, InboundText, TextOutcome};
use patient_administration_system::models::Address;
use patient_administration_system::models::admission::Admission;
use patient_administration_system::models::appointment::{Appointment, CancelledBy, Modality};
use patient_administration_system::models::communication::{
    DeliveryChannel, GeneratedLetter, LetterStatus, LetterTemplate,
};
use patient_administration_system::models::encounter::{Encounter, EncounterClass};
use patient_administration_system::models::facility::{Bed, BedStatus, Facility, Room, Ward};
use patient_administration_system::models::schedule::{Slot, SlotStatus};
use patient_administration_system::noshow::NoShowService;
use patient_administration_system::pifu::{Decision, NewEpisode, PifuService};
use patient_administration_system::rebooking::RebookService;
use patient_administration_system::reply_links::{LinkAction, LinkStatus, ReplyLinks};
use patient_administration_system::scheduling::CancelDetails;
use patient_administration_system::streaming::dispatcher::tick_with_limit;
use patient_administration_system::streaming::{DomainEvent, EventPublisher};
use patient_administration_system::transport::{LoggingTransportClient, TransportService};
use patient_administration_system::upstream::{
    HttpPersonClient, PersonClient, PersonCreate, StubPersonClient,
    UserContext as UpstreamUserContext,
};
use patient_administration_system::writeback::{
    ReplyAction, ReplyRequest, ReplyStatus, WriteBackService,
};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(std::io::sink)
        .try_init();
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

async fn make_beds(state: &AppState, tag: &str) -> (Bed, Bed) {
    let fac = FacilityRepository::create(
        &state.db,
        &Facility::new(
            format!("F4-{tag}"),
            format!("FC4-{tag}"),
            Address {
                use_type: None,
                line1: Some("1 Clinic Road".into()),
                line2: None,
                city: Some("TownA".into()),
                state: None,
                postal_code: Some("10001".into()),
                country: Some("ZZ".into()),
            },
        ),
    )
    .await
    .unwrap();
    let ward = WardRepository::create(
        &state.db,
        &Ward::new(fac.id, format!("W4-{tag}"), format!("WC4-{tag}"), 10),
    )
    .await
    .unwrap();
    let room = RoomRepository::create(
        &state.db,
        &Room::new(ward.id, format!("R4-{tag}"), format!("RC4-{tag}")),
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
    (b1, b2)
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn hl7v2_adt_changes_and_siu_s14_s15_edge_cases() {
    let stub = Arc::new(StubPersonClient::new());
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let app = router(state.clone());
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let up_ctx = UpstreamUserContext {
        user_id: Some("test".into()),
        user_ip: None,
        user_agent: None,
    };
    let mrn = format!("W4MRN-{tag}");
    let person_id = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "identifiers": [{ "system": "HOSP", "value": mrn }],
                    "name": { "family": "Evans", "given": ["Nia"] }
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
    let sched = common::new_schedule(&state.db).await;
    let s1 = common::free_slot(&state.db, sched.id, 10).await;
    let other_appt = state
        .scheduling
        .book_slot(s1.id, Uuid::new_v4(), &ctx)
        .await
        .unwrap();
    let s2 = common::free_slot(&state.db, sched.id, 11).await;
    let mine = state
        .scheduling
        .book_slot(s2.id, person_id, &ctx)
        .await
        .unwrap();
    state
        .scheduling
        .cancel_with(
            mine.id,
            CancelDetails {
                cancelled_by: CancelledBy::Patient,
                barrier_code: None,
                legacy_reason: None,
            },
            &ctx,
        )
        .await
        .unwrap();

    // SIU^S14 mismatch patient & terminal appointment.
    for (ctrl, appt_id) in [("S14M", other_appt.id), ("S14T", mine.id)] {
        let msg = format!(
            "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||SIU^S14|{ctrl}-{tag}|P|2.5\r\
             SCH||{appt_id}|||||Checkup||30|min|^^^20270601100000\r\
             PID|1||{mrn}^^^HOSP||Evans^Nia||19850505|F\r"
        );
        let (_, ack) = call_hl7(&app, "/api/hl7/v2/schedule-modify", &msg).await;
        assert!(ack.contains("MSA|AE|"), "{ctrl}: {ack}");
    }

    // SIU^S15 unknown appointment, mismatch patient, and already-cancelled appointment.
    for (ctrl, appt_id) in [
        ("S15U", Uuid::new_v4()),
        ("S15M", other_appt.id),
        ("S15T", mine.id),
    ] {
        let msg = format!(
            "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120100||SIU^S15|{ctrl}-{tag}|P|2.5\r\
             SCH||{appt_id}|||||||30|min|^^^20270601100000\r\
             PID|1||{mrn}^^^HOSP||Evans^Nia||19850505|F\r"
        );
        let (_, ack) = call_hl7(&app, "/api/hl7/v2/schedule-cancel", &msg).await;
        assert!(ack.contains("MSA|AE|"), "{ctrl}: {ack}");
    }

    // ADT^A40 missing MRG-1.1 -> AE.
    let a40_bad = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120200||ADT^A40|A40-{tag}|P|2.5\r\
         PID|1||{mrn}^^^HOSP||Evans^Nia||19850505|F\r\
         MRG|\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/merge", &a40_bad).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");

    // Admit + transfer + discharge so we can trigger ADT service error ACKs on A07/A11/A12/A13/A21/A22.
    let (b1, b2) = make_beds(&state, tag).await;
    let adm = state.adt.admit(person_id, b1.id, &ctx).await.unwrap();
    // A22 (leave-end) while not on leave -> AE.
    let a22 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120300||ADT^A22|A22-{tag}|P|2.5\r\
         PID|1||{mrn}^^^HOSP||Evans^Nia||19850505|F\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/leave-end", &a22).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");

    // Transfer b1 -> b2, mark origin b1 OutOfService -> A12 (cancel-transfer) fails with AE.
    state
        .adt
        .transfer(adm.admission.id, b2.id, &ctx)
        .await
        .unwrap();
    BedRepository::set_status_unchecked(&state.db, b1.id, BedStatus::OutOfService)
        .await
        .unwrap();
    let a12 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120400||ADT^A12|A12-{tag}|P|2.5\r\
         PID|1||{mrn}^^^HOSP||Evans^Nia||19850505|F\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/cancel-transfer", &a12).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");

    // Discharge then mark b2 OutOfService -> A13 (cancel-discharge) fails with AE.
    state.adt.discharge(adm.admission.id, &ctx).await.unwrap();
    BedRepository::set_status_unchecked(&state.db, b2.id, BedStatus::OutOfService)
        .await
        .unwrap();
    let a13 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120500||ADT^A13|A13-{tag}|P|2.5\r\
         PID|1||{mrn}^^^HOSP||Evans^Nia||19850505|F\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/cancel-discharge", &a13).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn inbound_multi_candidate_urgent_hold_and_rejected_reply_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let phone = format!(
        "+447700{:06}",
        u32::from_str_radix(&tag[..5], 16).unwrap() % 900_000 + 100_000
    );
    let person = Uuid::new_v4();

    state
        .db
        .run(Stmt::new(
            "INSERT INTO patient_communication_profiles (person_id, mobile_e164, updated_at) VALUES ($1, $2, now())",
            [person.into(), phone.clone().into()],
        ))
        .await
        .unwrap();
    let tpl = LetterRepository::create_template(
        &state.db,
        &LetterTemplate::new(format!("inb-{tag}"), "Rem".into(), "Hi".into()),
    )
    .await
    .unwrap();

    let svc_norm = format!("norm-{tag}");
    let sched = common::new_schedule_for(&state.db, &svc_norm).await;
    let s1 = common::free_slot(&state.db, sched.id, 10).await;
    let s2 = common::free_slot(&state.db, sched.id, 12).await;
    let a1 = state
        .scheduling
        .book_slot(s1.id, person, &ctx)
        .await
        .unwrap();
    let a2 = state
        .scheduling
        .book_slot(s2.id, person, &ctx)
        .await
        .unwrap();
    for appt_id in [a1.id, a2.id] {
        let l = GeneratedLetter {
            id: Uuid::new_v4(),
            template_id: tpl.id,
            person_id: person,
            appointment_id: Some(appt_id),
            channel: DeliveryChannel::Sms,
            rendered_subject: "Rem".into(),
            rendered_body: "Reminder".into(),
            status: LetterStatus::Sent,
            sent_at: Some(now),
            created_at: now,
            updated_at: now,
            trigger: "reminder".into(),
            trigger_ref: None,
            locale: Some("en-gb".into()),
        };
        LetterRepository::create_generated_letter(&state.db, &l)
            .await
            .unwrap();
    }

    let wb = Arc::new(WriteBackService::new(
        state.db.clone(),
        state.scheduling.clone(),
    ));
    let inbound = InboundService::new(state.db.clone(), wb);
    let send = |id: &str, body: &str| InboundText {
        message_id: format!("{id}-{tag}"),
        from: phone.clone(),
        body: body.into(),
        carrier: Some("test".into()),
        channel: Some("sms".into()),
        received_at: Some(now),
    };

    // Two reminded appointments -> CHANGE asks which (pending=reschedule), then "1" acts as Reschedule.
    let r = inbound.handle(send("chg1", "CHANGE"), &ctx).await.unwrap();
    assert_eq!(r.outcome, TextOutcome::Asked);
    let r = inbound.handle(send("chg2", "1"), &ctx).await.unwrap();
    assert_eq!(r.outcome, TextOutcome::NeedsStaff);

    // Two reminded appointments -> YES asks which (pending=confirm), then "1" acts as Confirm.
    let r = inbound.handle(send("yes1", "YES"), &ctx).await.unwrap();
    assert_eq!(r.outcome, TextOutcome::Asked);
    let r = inbound.handle(send("yes2", "1"), &ctx).await.unwrap();
    assert_eq!(r.outcome, TextOutcome::Applied);

    // Urgent pathway policy holds patient cancel -> NeedsStaff (HeldForCall).
    let p_urg = Uuid::new_v4();
    let phone_urg = format!(
        "+447701{:06}",
        u32::from_str_radix(&tag[..5], 16).unwrap() % 900_000 + 100_000
    );
    let svc_urg = format!("urg-{tag}");
    state
        .db
        .run(Stmt::new(
            "INSERT INTO patient_communication_profiles (person_id, mobile_e164, updated_at) VALUES ($1, $2, now())",
            [p_urg.into(), phone_urg.clone().into()],
        ))
        .await
        .unwrap();
    patient_administration_system::follow_up::FollowUpService::new(state.db.clone())
        .approve_policy(&svc_urg, "Clinical Lead", &ctx)
        .await
        .unwrap();
    let sched_u = common::new_schedule_for(&state.db, &svc_urg).await;
    let su = common::free_slot(&state.db, sched_u.id, 14).await;
    let au = state
        .scheduling
        .book_slot(su.id, p_urg, &ctx)
        .await
        .unwrap();
    let lu = GeneratedLetter {
        id: Uuid::new_v4(),
        template_id: tpl.id,
        person_id: p_urg,
        appointment_id: Some(au.id),
        channel: DeliveryChannel::Sms,
        rendered_subject: "Rem".into(),
        rendered_body: "Reminder".into(),
        status: LetterStatus::Sent,
        sent_at: Some(now),
        created_at: now,
        updated_at: now,
        trigger: "reminder".into(),
        trigger_ref: None,
        locale: Some("en-gb".into()),
    };
    LetterRepository::create_generated_letter(&state.db, &lu)
        .await
        .unwrap();
    let r = inbound
        .handle(
            InboundText {
                message_id: format!("ucan-{tag}"),
                from: phone_urg,
                body: "CANCEL".into(),
                carrier: Some("test".into()),
                channel: Some("sms".into()),
                received_at: Some(now),
            },
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(r.outcome, TextOutcome::NeedsStaff);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn transport_failure_no_client_unconfirmed_and_cancel_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let sched = common::new_schedule(&state.db).await;
    let s1 = common::free_slot(&state.db, sched.id, 15).await;
    let person = Uuid::new_v4();
    let appt = state
        .scheduling
        .book_slot(s1.id, person, &ctx)
        .await
        .unwrap();

    // No person_client + unconfirmed appointment -> no-op.
    let no_pc = TransportService::new(state.db.clone(), Some(Arc::new(LoggingTransportClient)));
    no_pc.on_confirmed(appt.id).await.unwrap();
    no_pc.on_cancelled(appt.id).await.unwrap();

    // Mark confirmed + eligible + consented, but no_pc still has person_client = None.
    state
        .db
        .run(Stmt::new(
            "UPDATE appointments SET confirmed_at = now() WHERE id = $1",
            [appt.id.into()],
        ))
        .await
        .unwrap();
    no_pc
        .set_eligible(person, "Clerk", "mobility", &ctx)
        .await
        .unwrap();
    no_pc
        .record_consent(person, "Clerk", "portal", &ctx)
        .await
        .unwrap();
    no_pc.on_confirmed(appt.id).await.unwrap();
    assert!(no_pc.booking_for(appt.id).await.unwrap().is_none());

    // Failing person_client -> marks booking Failed and creates staff_call_task.
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let failing_pc = HttpPersonClient::new(
        "http://127.0.0.1:1".into(),
        std::time::Duration::from_secs(2),
        None,
    )
    .unwrap();
    let failing = no_pc.with_person_client(Arc::new(failing_pc));
    failing.on_confirmed(appt.id).await.unwrap();
    let b = failing.booking_for(appt.id).await.unwrap().unwrap();
    assert_eq!(b.status.as_str(), "failed");
    assert!(common::call_is_open(&state.db, appt.id, "transport_failed").await);

    // Calling on_cancelled when booking has provider_ref = None -> no-op ok.
    failing.on_cancelled(appt.id).await.unwrap();

    // Re-confirming an already booked appointment is a no-op.
    let stub = Arc::new(StubPersonClient::new());
    let up_ctx = UpstreamUserContext {
        user_id: Some("t".into()),
        user_ip: None,
        user_agent: None,
    };
    let p2 = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "addresses": [{ "text": "1 Main St" }]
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
    let s2 = common::free_slot(&state.db, sched.id, 16).await;
    let a2 = state.scheduling.book_slot(s2.id, p2, &ctx).await.unwrap();
    state
        .db
        .run(Stmt::new(
            "UPDATE appointments SET confirmed_at = now() WHERE id = $1",
            [a2.id.into()],
        ))
        .await
        .unwrap();
    let ok_svc = no_pc.with_person_client(stub);
    ok_svc
        .set_eligible(p2, "Clerk", "mobility", &ctx)
        .await
        .unwrap();
    ok_svc
        .record_consent(p2, "Clerk", "portal", &ctx)
        .await
        .unwrap();
    ok_svc.on_confirmed(a2.id).await.unwrap();
    ok_svc.on_confirmed(a2.id).await.unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn writeback_rebooking_and_reply_links_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let person = Uuid::new_v4();
    let sched = common::new_schedule(&state.db).await;

    // Past appointment for WriteBack::Convert (already_started) and RebookService::offer (already started).
    let past_start = now - SignedDuration::from_hours(4);
    let past_appt = Appointment::new(
        person,
        past_start,
        past_start + SignedDuration::from_mins(30),
    );
    AppointmentRepository::create(&state.db, &past_appt)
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
    assert!(rebook.offer(past_appt.id).await.is_err());

    // WriteBack Convert without modality, Convert on started appt, Rebook without new_slot_id, Rebook on cancelled appt.
    let base_req = |id: &str, action: ReplyAction, appt_id: Uuid| ReplyRequest {
        message_id: format!("{id}-{}", Uuid::new_v4()),
        action,
        appointment_id: appt_id,
        person_id: person,
        channel: Some("api".into()),
        barrier_code: None,
        new_slot_id: None,
        modality: None,
        received_at: Some(now),
    };
    assert!(
        wb.apply(base_req("cm", ReplyAction::Convert, past_appt.id), &ctx)
            .await
            .is_err()
    );
    let mut conv_started = base_req("cs", ReplyAction::Convert, past_appt.id);
    conv_started.modality = Some(Modality::Video);
    let r = wb.apply(conv_started, &ctx).await.unwrap();
    assert_eq!(r.status, ReplyStatus::Rejected);

    let s1 = common::free_slot(&state.db, sched.id, 10).await;
    let s2 = common::free_slot(&state.db, sched.id, 11).await;
    let a1 = state
        .scheduling
        .book_slot(s1.id, person, &ctx)
        .await
        .unwrap();
    assert!(
        wb.apply(base_req("rn", ReplyAction::Rebook, a1.id), &ctx)
            .await
            .is_err()
    );

    // RebookService::choose unknown offer & offer for different appointment.
    let offer = rebook.offer(a1.id).await.unwrap();
    assert!(
        rebook
            .choose(a1.id, Uuid::new_v4(), s2.id, &ctx)
            .await
            .is_err()
    );
    assert!(
        rebook
            .choose(past_appt.id, offer.offer_id.unwrap(), s2.id, &ctx)
            .await
            .is_err()
    );

    // Cancel a1, then WriteBack Rebook -> not_movable, ReplyLinks Confirm -> LinkStatus::Rejected.
    state
        .scheduling
        .cancel_with(
            a1.id,
            CancelDetails {
                cancelled_by: CancelledBy::Patient,
                barrier_code: None,
                legacy_reason: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    let mut rb_canc = base_req("rc", ReplyAction::Rebook, a1.id);
    rb_canc.new_slot_id = Some(s2.id);
    let r = wb.apply(rb_canc, &ctx).await.unwrap();
    assert_eq!(r.status, ReplyStatus::Rejected);

    let rl = ReplyLinks::new(state.db.clone(), wb.clone(), rebook);
    let tok = patient_administration_system::reply_links::mint(
        &state.db,
        a1.id,
        person,
        now + SignedDuration::from_hours(12),
    )
    .await
    .unwrap();
    let out = rl
        .act(&tok, LinkAction::Confirm, false, &ctx)
        .await
        .unwrap();
    assert_eq!(out.status, LinkStatus::Rejected);

    let exp_tok = patient_administration_system::reply_links::mint(
        &state.db,
        a1.id,
        person,
        now - SignedDuration::from_hours(1),
    )
    .await
    .unwrap();
    assert!(rl.choose(&exp_tok, s2.id, &ctx).await.is_err());
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn pifu_group_sessions_and_billing_repo_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let person = Uuid::new_v4();
    let sched = common::new_schedule(&state.db).await;

    // PifuService: unknown episode on request & review, request on closed episode -> RequestRoute::Person.
    let pifu = PifuService::new(state.db.clone());
    assert!(
        pifu.request(Uuid::new_v4(), "portal", now, &ctx)
            .await
            .is_err()
    );
    assert!(
        pifu.review(Uuid::new_v4(), Decision::Discharge, "Dr A", now, &ctx)
            .await
            .is_err()
    );
    let ep = pifu
        .open(
            person,
            &NewEpisode {
                service_type: &format!("pifu-{}", &Uuid::new_v4().simple().to_string()[..8]),
                conditions: "Contact clinic if symptoms flare up again",
                opened_by: "Dr A",
                expires_at: now + SignedDuration::from_hours(24 * 30),
                urgent_override_by: None,
            },
            now,
            &ctx,
        )
        .await
        .unwrap();
    pifu.review(
        ep.id,
        Decision::Discharge,
        "Dr A",
        now + SignedDuration::from_hours(24 * 31),
        &ctx,
    )
    .await
    .unwrap();
    let req_closed = pifu.request(ep.id, "portal", now, &ctx).await.unwrap();
    assert_eq!(req_closed.route.as_str(), "person");

    // Group session full branch in scheduling/booking.rs + BillingRepository::find_invoice_by_id.
    let gs = GroupSessionService::new(state.db.clone());
    let gs_slot = common::free_slot(&state.db, sched.id, 18).await;
    gs.set_capacity(gs_slot.id, 2, "Lead", &ctx).await.unwrap();
    state
        .scheduling
        .book_slot(gs_slot.id, Uuid::new_v4(), &ctx)
        .await
        .unwrap();
    state
        .scheduling
        .book_slot(gs_slot.id, Uuid::new_v4(), &ctx)
        .await
        .unwrap();
    // Force status back to 'free' while 2/2 booked to hit the defensive booked >= capacity guard.
    SlotRepository::update_status(&state.db, gs_slot.id, SlotStatus::Free)
        .await
        .unwrap();
    assert!(
        state
            .scheduling
            .book_slot(gs_slot.id, Uuid::new_v4(), &ctx)
            .await
            .is_err()
    );
    assert!(
        BillingRepository::find_invoice_by_id(&state.db, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
}

struct StreamingFailPublisher;
#[async_trait]
impl EventPublisher for StreamingFailPublisher {
    async fn publish(&self, _event: DomainEvent) -> patient_administration_system::Result<()> {
        Err(patient_administration_system::Error::Streaming(
            "transport down".into(),
        ))
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn adt_discharge_no_history_pre_admit_cancel_and_dispatcher_budget_edge_cases() {
    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let (b1, b2) = make_beds(&state, tag).await;

    // Admission with NO bed_assignment history -> cancel_discharge hits "no bed_assignment history".
    let enc_no_ba = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
    EncounterRepository::create(&state.db, &enc_no_ba)
        .await
        .unwrap();
    let adm_no_ba = Admission::new(enc_no_ba.id, b1.id);
    AdmissionRepository::create(&state.db, &adm_no_ba)
        .await
        .unwrap();
    assert!(
        state
            .adt
            .cancel_discharge(adm_no_ba.id, &ctx)
            .await
            .is_err()
    );

    // Admission WITH bed_assignment history and Available bed, but NO discharge row -> "no discharge to cancel".
    let res = state.adt.admit(Uuid::new_v4(), b1.id, &ctx).await.unwrap();
    BedRepository::set_status_unchecked(&state.db, b1.id, BedStatus::Available)
        .await
        .unwrap();
    assert!(
        state
            .adt
            .cancel_discharge(res.admission.id, &ctx)
            .await
            .is_err()
    );

    // cancel_pre_admit on a Reserved bed for a person with NO planned encounter -> hits admission.rs 265-269.
    let _ = state
        .adt
        .pre_admit_held(Uuid::new_v4(), b2.id, None, Some(30), &ctx)
        .await
        .unwrap();
    assert!(
        state
            .adt
            .cancel_pre_admit(Uuid::new_v4(), b2.id, None, &ctx)
            .await
            .is_err()
    );

    // Outbox dispatcher: Error::Streaming hits _ => None retry_after AND hits retry budget dead-letter warn!
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let probe = serde_json::json!({ "wave4": tag });
    OutboxRepository::publish(&state.db, "Wave4StreamingFail", &probe)
        .await
        .unwrap();
    let fail_pub: Arc<dyn EventPublisher> = Arc::new(StreamingFailPublisher);
    let _ = tick_with_limit(&state.db, &fail_pub, 2, 500).await.unwrap();
    state
        .db
        .run(Stmt::text(
            "UPDATE outbox_events SET next_attempt_at = now() - interval '1 second' WHERE published = false",
        ))
        .await
        .unwrap();
    let _ = tick_with_limit(&state.db, &fail_pub, 2, 500).await.unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn noshow_rollout_calibration_suppressed_and_assess_edge_cases() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let ns = NoShowService::new(state.db.clone());
    let now = Timestamp::now();

    // Out-of-range days rejected.
    assert!(ns.evaluation(2, None).await.is_err());

    // Insert 2 fulfilled/no_show appointments with noshow_assessments in the same tenth (< k=10)
    // so evaluation() produces a suppressed CalibrationCell.
    let sched = common::new_schedule(&state.db).await;
    for (idx, status) in ["fulfilled", "no_show"].into_iter().enumerate() {
        let start = now - SignedDuration::from_hours(24 * (i64::try_from(idx).unwrap() + 2));
        let slot = SlotRepository::create(
            &state.db,
            &Slot::new(sched.id, start, start + SignedDuration::from_mins(30)),
        )
        .await
        .unwrap();
        let mut appt =
            Appointment::new(Uuid::new_v4(), start, start + SignedDuration::from_mins(30));
        appt.slot_id = Some(slot.id);
        AppointmentRepository::create(&state.db, &appt)
            .await
            .unwrap();
        state
            .db
            .run(Stmt::new(
                "UPDATE appointments SET status = $2 WHERE id = $1",
                [appt.id.into(), status.into()],
            ))
            .await
            .unwrap();
        state
            .db
            .run(Stmt::new(
                "INSERT INTO noshow_assessments (appointment_id, probability, factors, sample_size, model_version, computed_at, computed_on) \
                 VALUES ($1, 0.85, '[]'::jsonb, 10, 'v1', now(), current_date) ON CONFLICT DO NOTHING",
                [appt.id.into()],
            ))
            .await
            .unwrap();
    }
    let eval = ns.evaluation(30, Some(500)).await.unwrap();
    assert!(eval.calibration.iter().any(|c| c.suppressed));

    // Approve both reviews & enable PAS_NOSHOW_SCORE so assess(unknown_id) hits inputs_for -> None & NotFound.
    ns.record_review(
        "fairness",
        "Reviewer F",
        "approved",
        "Checked calibration across all demographic bands and confirmed parity meets acceptance criteria.",
        &ctx,
    )
    .await
    .unwrap();
    ns.record_review(
        "clinical_safety",
        "Reviewer S",
        "approved",
        "Reviewed clinical safety case and confirmed support-only boundaries are strictly enforced.",
        &ctx,
    )
    .await
    .unwrap();
    let prev = std::env::var("PAS_NOSHOW_SCORE").ok();
    // SAFETY: serialized DB test (--test-threads=1); restored before return.
    unsafe { std::env::set_var("PAS_NOSHOW_SCORE", "true") };
    let res = ns.assess(Uuid::new_v4()).await;
    // SAFETY: restore.
    unsafe {
        match prev {
            Some(v) => std::env::set_var("PAS_NOSHOW_SCORE", v),
            None => std::env::remove_var("PAS_NOSHOW_SCORE"),
        }
    }
    assert!(res.is_err());

    // Duplicate reply via WriteBackService::apply returns the stored Applied reply.
    let s_wb = common::free_slot(&state.db, sched.id, 20).await;
    let p_wb = Uuid::new_v4();
    let a_wb = state
        .scheduling
        .book_slot(s_wb.id, p_wb, &ctx)
        .await
        .unwrap();
    let req = ReplyRequest {
        message_id: format!("dup-tx-{}", Uuid::new_v4()),
        action: ReplyAction::Confirm,
        appointment_id: a_wb.id,
        person_id: p_wb,
        channel: Some("api".into()),
        barrier_code: None,
        new_slot_id: None,
        modality: None,
        received_at: Some(now),
    };
    let wb = WriteBackService::new(state.db.clone(), state.scheduling.clone());
    let _ = wb.apply(req.clone(), &ctx).await.unwrap();
    let dup = wb.apply(req, &ctx).await.unwrap();
    assert_eq!(dup.status, ReplyStatus::Applied);
}

struct FailingSender;
#[async_trait]
impl patient_administration_system::communication::MessageSender for FailingSender {
    async fn send(
        &self,
        _to: &str,
        _subject: &str,
        _body: &str,
    ) -> patient_administration_system::Result<()> {
        Err(patient_administration_system::Error::upstream(
            "carrier rejected",
        ))
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn communication_missing_contact_and_sender_failure_edge_cases() {
    use patient_administration_system::communication::CommunicationService;

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let ctx = UserContext::system();
    let up_ctx = UpstreamUserContext {
        user_id: Some("test".into()),
        user_ip: None,
        user_agent: None,
    };
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_test_writer()
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let comm = CommunicationService::new(state.db.clone(), state.publisher.clone())
        .with_person_client(stub.clone())
        .with_sender(DeliveryChannel::Email, Arc::new(FailingSender));
    let tpl = LetterRepository::create_template(
        &state.db,
        &LetterTemplate::new(
            format!("comm5-{}", &Uuid::new_v4().simple().to_string()[..8]),
            "Hello".into(),
            "Body text".into(),
        ),
    )
    .await
    .unwrap();

    // Person with no email -> hits info! no contact point, stays Pending.
    let no_email = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({ "name": { "family": "NoEmail", "given": ["A"] } })
                    .as_object()
                    .unwrap()
                    .clone(),
            },
            &up_ctx,
        )
        .await
        .unwrap()
        .id;
    let l1 = comm
        .generate_letter(
            tpl.id,
            no_email,
            None,
            DeliveryChannel::Email,
            serde_json::json!({}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(l1.status, LetterStatus::Pending);

    // Person with email -> FailingSender returns Err -> hits warn! send failed, marks Failed.
    let with_email = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "name": { "family": "HasEmail", "given": ["B"] },
                    "telecom": [{ "system": "email", "value": "b@example.invalid" }]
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
    let l2 = comm
        .generate_letter(
            tpl.id,
            with_email,
            None,
            DeliveryChannel::Email,
            serde_json::json!({}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(l2.status, LetterStatus::Failed);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn suspicions_subtype_scheme_and_unknown_condition_edge_cases() {
    use patient_administration_system::referrals::{NewReferral, ReferralService};
    use patient_administration_system::suspicions::{
        Amendment, NewSuspicion, Profile, SuspicionService,
    };
    use patient_administration_system::waitlist::WaitlistService;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let profile = Arc::new(Profile::from_env());
    let Some(cond) = profile.conditions.iter().find(|c| c.subtypes.is_some()) else {
        return;
    };
    let cond_code = cond.code.clone();
    let sub = cond.subtypes.as_ref().unwrap();
    let scheme = sub.scheme.clone();
    let code = sub.codes[0].code.clone();
    let waitlist = Arc::new(WaitlistService::new(
        state.db.clone(),
        state.publisher.clone(),
    ));
    let referrals = ReferralService::new(state.db.clone(), waitlist);
    let (referral, _) = referrals
        .create(
            NewReferral {
                person_id: Uuid::new_v4(),
                referring_worker_id: None,
                target_service: format!("susp5-{}", &Uuid::new_v4().simple().to_string()[..8]),
                reason: Some("red flag".into()),
                source: "gp".into(),
                external_ref: None,
                received_at: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    let today = Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    let svc = SuspicionService::new(state.db.clone(), profile);
    let susp = svc
        .record(
            referral.id,
            NewSuspicion {
                condition: cond_code,
                subtype: Some(code.clone()),
                subtype_scheme: Some(scheme),
                unique_pathway_identifier: None,
                suspected_on: today,
                suspected_by: "Dr Jones".into(),
                recorded_by: "Clerk A".into(),
            },
            &ctx,
        )
        .await
        .unwrap();

    // Wrong subtype_scheme -> validation error (lines 554-560).
    assert!(
        svc.amend_if_unchanged(
            susp.id,
            Amendment {
                suspected_on: None,
                suspected_by: None,
                subtype: Some(code.clone()),
                subtype_scheme: Some("wrong_scheme".into()),
                reason: "test wrong scheme".into(),
                amended_by: "Clerk B".into(),
            },
            None,
            &ctx,
        )
        .await
        .is_err()
    );

    // Condition no longer in active profile -> validation error (lines 547-548).
    state
        .db
        .run(Stmt::new(
            "UPDATE suspected_conditions SET condition = 'retired_code' WHERE id = $1",
            [susp.id.into()],
        ))
        .await
        .unwrap();
    assert!(
        svc.amend_if_unchanged(
            susp.id,
            Amendment {
                suspected_on: None,
                suspected_by: None,
                subtype: Some(code),
                subtype_scheme: None,
                reason: "test retired condition".into(),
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
async fn adt_movements_mismatched_bed_no_ba_and_hl7_adt_errors_edge_cases() {
    use patient_administration_system::models::admission::BedAssignment;

    let stub = Arc::new(StubPersonClient::new());
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let app = router(state.clone());
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let (b1, b2) = make_beds(&state, tag).await;
    let (b3, _) = make_beds(&state, &format!("x{tag}")).await;

    // change_to_outpatient with NO active bed assignment -> hits movements.rs 277-281.
    let enc_empty = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
    EncounterRepository::create(&state.db, &enc_empty)
        .await
        .unwrap();
    let adm_empty = Admission::new(enc_empty.id, b1.id);
    AdmissionRepository::create(&state.db, &adm_empty)
        .await
        .unwrap();
    assert!(
        state
            .adt
            .change_to_outpatient(adm_empty.id, None, &ctx)
            .await
            .is_err()
    );

    // cancel_transfer when active bed_assignment is on b3 != transfer.to_bed_id (b2) -> movements.rs 408-411.
    let p_tr = Uuid::new_v4();
    let res = state.adt.admit(p_tr, b1.id, &ctx).await.unwrap();
    state
        .adt
        .transfer(res.admission.id, b2.id, &ctx)
        .await
        .unwrap();
    let active = AdmissionRepository::find_active_by_encounter(&state.db, res.encounter.id)
        .await
        .unwrap()
        .unwrap();
    AdmissionRepository::release_bed_assignment(&state.db, active.id)
        .await
        .unwrap();
    let other_ba = BedAssignment::new(res.encounter.id, b3.id);
    AdmissionRepository::create_bed_assignment(&state.db, &other_ba)
        .await
        .unwrap();
    assert!(
        state
            .adt
            .cancel_transfer(res.admission.id, None, &ctx)
            .await
            .is_err()
    );

    // HL7 ADT A21 twice -> 2nd fails (adt_changes.rs 404); A07 with an OutOfService bed is taken, because a bed's state never stops a patient leaving (FR-266); A11 after it fails, because the patient is no longer an inpatient.
    let up_ctx = UpstreamUserContext {
        user_id: Some("test".into()),
        user_ip: None,
        user_agent: None,
    };
    let mrn = format!("ADTE-{tag}");
    let p_hl7 = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "identifiers": [{ "system": "HOSP", "value": mrn }],
                    "name": { "family": "Hill", "given": ["Sam"] }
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
    let (_, b4) = make_beds(&state, &format!("y{tag}")).await;
    let _ = state.adt.admit(p_hl7, b4.id, &ctx).await.unwrap();
    let a21 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A21|A21A-{tag}|P|2.5\r\
         PID|1||{mrn}^^^HOSP||Hill^Sam||19850505|M\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/leave-start", &a21).await;
    assert!(ack.contains("MSA|AA|"), "{ack}");
    let a21_dup = a21.replace("A21A-", "A21B-");
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/leave-start", &a21_dup).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");

    BedRepository::set_status_unchecked(&state.db, b4.id, BedStatus::OutOfService)
        .await
        .unwrap();
    for (ctrl, kind, path, code) in [
        (
            "A07E",
            "ADT^A07",
            "/api/hl7/v2/change-to-outpatient",
            "MSA|AA|",
        ),
        ("A11E", "ADT^A11", "/api/hl7/v2/cancel-admit", "MSA|AE|"),
    ] {
        let msg = format!(
            "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120100||{kind}|{ctrl}-{tag}|P|2.5\r\
             PID|1||{mrn}^^^HOSP||Hill^Sam||19850505|M\r"
        );
        let (_, ack) = call_hl7(&app, path, &msg).await;
        assert!(ack.contains(code), "{ctrl}: {ack}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn ihe_proposals_contention_overlap_booked_and_subscriptions_delivery_edge_cases() {
    use patient_administration_system::models::appointment::AppointmentStatus;
    use patient_administration_system::scheduling::ihe::FindQuery;
    use patient_administration_system::subscriptions::SubscriptionService;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let sched = common::new_schedule(&state.db).await;

    // 1. Two proposals for the same slot before holding -> hold #1 ok, hold #2 hits line 222.
    let s1 = common::free_slot(&state.db, sched.id, 30).await;
    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();
    let q = |patient: Uuid, s: &Slot| FindQuery {
        patient,
        start: s.start_datetime - SignedDuration::from_mins(5),
        end: s.end_datetime + SignedDuration::from_mins(5),
        practitioner: None,
        location: None,
        count: 5,
    };
    let pr1 = state
        .scheduling
        .find_proposals(&q(p1, &s1), now, &ctx)
        .await
        .unwrap();
    // Only this test's slot: the search has no practitioner or location, so another test's slot at the same
    // time can come first, and its resource may already be booked.
    let pr1: Vec<_> = pr1.into_iter().filter(|p| p.slot_id == s1.id).collect();
    let pr2 = state
        .scheduling
        .find_proposals(&q(p2, &s1), now, &ctx)
        .await
        .unwrap();
    // Only this test's slot: the search has no practitioner or location, so another test's slot at the same
    // time can come first, and its resource may already be booked.
    let pr2: Vec<_> = pr2.into_iter().filter(|p| p.slot_id == s1.id).collect();
    state
        .scheduling
        .hold_proposal(pr1[0].id, now, SignedDuration::from_mins(10), &ctx)
        .await
        .unwrap();
    assert!(
        state
            .scheduling
            .hold_proposal(pr2[0].id, now, SignedDuration::from_mins(10), &ctx)
            .await
            .is_err()
    );

    // 2. Book proposal #1, then book again -> already booked (line 289).
    let _ = state
        .scheduling
        .book_proposal(pr1[0].id, now, &ctx)
        .await
        .unwrap();
    assert!(
        state
            .scheduling
            .book_proposal(pr1[0].id, now, &ctx)
            .await
            .is_err()
    );

    // 3. Slot becomes non-free after proposal -> hold_proposal hits line 212.
    let s2 = common::free_slot(&state.db, sched.id, 31).await;
    let pr3 = state
        .scheduling
        .find_proposals(&q(p1, &s2), now, &ctx)
        .await
        .unwrap();
    // Only this test's slot: the search has no practitioner or location, so another test's slot at the same
    // time can come first, and its resource may already be booked.
    let pr3: Vec<_> = pr3.into_iter().filter(|p| p.slot_id == s2.id).collect();
    SlotRepository::update_status(&state.db, s2.id, SlotStatus::Busy)
        .await
        .unwrap();
    assert!(
        state
            .scheduling
            .hold_proposal(pr3[0].id, now, SignedDuration::from_mins(10), &ctx)
            .await
            .is_err()
    );

    // 4. Overlapping appointment created after proposal -> hold_proposal hits lines 233-235.
    let s3 = common::free_slot(&state.db, sched.id, 32).await;
    let p3 = Uuid::new_v4();
    let pr4 = state
        .scheduling
        .find_proposals(&q(p3, &s3), now, &ctx)
        .await
        .unwrap();
    // Only this test's slot: the search has no practitioner or location, so another test's slot at the same
    // time can come first, and its resource may already be booked.
    let pr4: Vec<_> = pr4.into_iter().filter(|p| p.slot_id == s3.id).collect();
    let mut clash = Appointment::new(p3, s3.start_datetime, s3.end_datetime);
    clash.status = AppointmentStatus::Booked;
    AppointmentRepository::create(&state.db, &clash)
        .await
        .unwrap();
    assert!(
        state
            .scheduling
            .hold_proposal(pr4[0].id, now, SignedDuration::from_mins(10), &ctx)
            .await
            .is_err()
    );

    // 5. WriteBack::Convert on a Booked past appointment -> already_started (writeback/mod.rs 536).
    let past = now - SignedDuration::from_hours(3);
    let mut past_booked = Appointment::new(p3, past, past + SignedDuration::from_mins(30));
    past_booked.status = AppointmentStatus::Booked;
    AppointmentRepository::create(&state.db, &past_booked)
        .await
        .unwrap();
    let wb = WriteBackService::new(state.db.clone(), state.scheduling.clone());
    let conv_res = wb
        .apply(
            ReplyRequest {
                message_id: format!("conv-past-{}", Uuid::new_v4()),
                action: ReplyAction::Convert,
                appointment_id: past_booked.id,
                person_id: p3,
                channel: Some("api".into()),
                barrier_code: None,
                new_slot_id: None,
                modality: Some(Modality::Video),
                received_at: Some(now),
            },
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(conv_res.reject_reason.as_deref(), Some("already_started"));

    // 6. SubscriptionService: get unknown -> NotFound (378), tick against unreachable localhost:1 -> 571.
    let subs = SubscriptionService::new(state.db.clone());
    assert!(subs.get(Uuid::new_v4()).await.is_err());
    let sub_unreach = subs
        .create(
            "appointment",
            "http://localhost:1/hook",
            None,
            "Admin",
            &ctx,
        )
        .await
        .unwrap();
    OutboxRepository::publish(
        &state.db,
        "AppointmentBooked",
        &serde_json::json!({ "appointment_id": past_booked.id }),
    )
    .await
    .unwrap();
    let _ = subs.tick(Timestamp::now()).await.unwrap();
    let _ = subs.end(sub_unreach.id, &ctx).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn inbound_rejected_reply_on_cancelled_appointment_edge_case() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let phone = format!(
        "+447702{:06}",
        u32::from_str_radix(&tag[..5], 16).unwrap() % 900_000 + 100_000
    );
    let person = Uuid::new_v4();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO patient_communication_profiles (person_id, mobile_e164, updated_at) VALUES ($1, $2, now())",
            [person.into(), phone.clone().into()],
        ))
        .await
        .unwrap();
    let sched = common::new_schedule(&state.db).await;
    let s1 = common::free_slot(&state.db, sched.id, 14).await;
    let a1 = state
        .scheduling
        .book_slot(s1.id, person, &ctx)
        .await
        .unwrap();
    let tpl = LetterRepository::create_template(
        &state.db,
        &LetterTemplate::new(format!("inbr-{tag}"), "Rem".into(), "Hi".into()),
    )
    .await
    .unwrap();
    let l = GeneratedLetter {
        id: Uuid::new_v4(),
        template_id: tpl.id,
        person_id: person,
        appointment_id: Some(a1.id),
        channel: DeliveryChannel::Sms,
        rendered_subject: "Rem".into(),
        rendered_body: "Reminder".into(),
        status: LetterStatus::Sent,
        sent_at: Some(now),
        created_at: now,
        updated_at: now,
        trigger: "reminder".into(),
        trigger_ref: None,
        locale: Some("en-gb".into()),
    };
    LetterRepository::create_generated_letter(&state.db, &l)
        .await
        .unwrap();

    // Ask "which?" with two candidates by also booking a2, then cancel a1 BEFORE replying "1" -> Rejected!
    let s2 = common::free_slot(&state.db, sched.id, 15).await;
    let a2 = state
        .scheduling
        .book_slot(s2.id, person, &ctx)
        .await
        .unwrap();
    let l2 = GeneratedLetter {
        id: Uuid::new_v4(),
        appointment_id: Some(a2.id),
        ..l
    };
    LetterRepository::create_generated_letter(&state.db, &l2)
        .await
        .unwrap();

    let wb = Arc::new(WriteBackService::new(
        state.db.clone(),
        state.scheduling.clone(),
    ));
    let inbound = InboundService::new(state.db.clone(), wb);
    let r1 = inbound
        .handle(
            InboundText {
                message_id: format!("rej1-{tag}"),
                from: phone.clone(),
                body: "YES".into(),
                carrier: Some("test".into()),
                channel: Some("sms".into()),
                received_at: Some(now),
            },
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(r1.outcome, TextOutcome::Asked);

    // Cancel a1 before the patient answers "1" so WriteBack rejects confirming a cancelled appointment!
    state
        .scheduling
        .cancel_with(
            a1.id,
            CancelDetails {
                cancelled_by: CancelledBy::Patient,
                barrier_code: None,
                legacy_reason: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    let r2 = inbound
        .handle(
            InboundText {
                message_id: format!("rej2-{tag}"),
                from: phone,
                body: "1".into(),
                carrier: Some("test".into()),
                channel: Some("sms".into()),
                received_at: Some(now),
            },
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(r2.outcome, TextOutcome::Rejected);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn ladder_and_reminders_failed_send_and_no_channel_edge_cases() {
    use patient_administration_system::communication::CommunicationService;
    use patient_administration_system::communication::ladder::LadderService;
    use patient_administration_system::communication::reminders::ReminderService;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let ctx = UserContext::system();
    let up_ctx = UpstreamUserContext {
        user_id: Some("test".into()),
        user_ip: None,
        user_agent: None,
    };
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let now = Timestamp::now();
    let sched = common::new_schedule(&state.db).await;

    // 1. Ladder + Reminders with NO contact info -> Delivery::NoChannel + skipped_no_channel.
    let no_contact = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({ "name": { "family": "Silent", "given": ["A"] } })
                    .as_object()
                    .unwrap()
                    .clone(),
            },
            &up_ctx,
        )
        .await
        .unwrap()
        .id;
    let s1 = common::free_slot_in_hours(&state.db, sched.id, 144).await;
    let a1 = state
        .scheduling
        .book_slot(s1.id, no_contact, &ctx)
        .await
        .unwrap();
    let comm_none = Arc::new(
        CommunicationService::new(state.db.clone(), state.publisher.clone())
            .with_person_client(stub.clone()),
    );
    let ladder_none = LadderService::new(state.db.clone(), comm_none.clone());
    let rep = ladder_none.run_for(vec![a1.clone()], now).await.unwrap();
    assert_eq!(rep.considered, 1);

    let rem_none = ReminderService::new(state.db.clone(), comm_none);
    let r_empty = rem_none
        .remind(&[], &[DeliveryChannel::Email], vec![a1], now)
        .await
        .unwrap();
    assert_eq!(r_empty.skipped_no_channel, 1);

    // 2. Ladder + Reminders with FailingSender on Email -> Delivery::Failed, StepOutcome::Failed, reminder warn!.
    let with_email = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "name": { "family": "Bounced", "given": ["B"] },
                    "telecom": [{ "system": "email", "value": "bounce@example.invalid" }]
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
    let s2 = common::free_slot_in_hours(&state.db, sched.id, 144).await;
    let a2 = state
        .scheduling
        .book_slot(s2.id, with_email, &ctx)
        .await
        .unwrap();
    let comm_fail = Arc::new(
        CommunicationService::new(state.db.clone(), state.publisher.clone())
            .with_person_client(stub.clone())
            .with_sender(DeliveryChannel::Email, Arc::new(FailingSender)),
    );
    let ladder_fail = LadderService::new(state.db.clone(), comm_fail.clone());
    let rep_f = ladder_fail.run_for(vec![a2.clone()], now).await.unwrap();
    assert_eq!(rep_f.considered, 1);

    // 3. Unreachable PersonClient makes generate_letter_for return Err -> hits ladder send failed + StepOutcome::Failed!
    let s3 = common::free_slot_in_hours(&state.db, sched.id, 146).await;
    let a3 = state
        .scheduling
        .book_slot(s3.id, with_email, &ctx)
        .await
        .unwrap();
    let bad_pc = Arc::new(
        HttpPersonClient::new(
            "http://127.0.0.1:1".into(),
            std::time::Duration::from_secs(2),
            None,
        )
        .unwrap(),
    );
    let comm_err = Arc::new(
        CommunicationService::new(state.db.clone(), state.publisher.clone())
            .with_person_client(bad_pc)
            .with_sender(DeliveryChannel::Email, Arc::new(FailingSender)),
    );
    let ladder_err = LadderService::new(state.db.clone(), comm_err.clone());
    let rep_e = ladder_err.run_for(vec![a3.clone()], now).await.unwrap();
    assert_eq!(rep_e.considered, 1);
    let rem_err = ReminderService::new(state.db.clone(), comm_err);
    let tpls = rem_err
        .ensure_templates_named("appointment_reminder")
        .await
        .unwrap();
    let _ = rem_err
        .remind(&tpls, &[DeliveryChannel::Email], vec![a3], now)
        .await
        .unwrap();

    let rem_fail = ReminderService::new(state.db.clone(), comm_fail);
    let _ = rem_fail
        .remind(&tpls, &[DeliveryChannel::Email], vec![a2], now)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn standby_and_backfill_edge_cases() {
    use patient_administration_system::backfill::{BackfillService, OfferState};
    use patient_administration_system::communication::CommunicationService;
    use patient_administration_system::standby::{CandidateFilter, StandbyInput, StandbyService};

    let state = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let svc_name = format!("sb6-{}", &Uuid::new_v4().simple().to_string()[..8]);

    // StandbyService: unknown deactivate, double deactivate, book unknown/inactive, bad range, service-less release.
    let standby = Arc::new(StandbyService::new(
        state.db.clone(),
        state.scheduling.clone(),
    ));
    assert!(standby.deactivate(Uuid::new_v4(), &ctx).await.is_err());
    let entry = standby
        .add(
            StandbyInput {
                person_id: Uuid::new_v4(),
                service_type: svc_name.clone(),
                short_notice_ok: true,
                language: None,
                needs_transport: false,
                phone_only: false,
            },
            &ctx,
        )
        .await
        .unwrap();
    standby.deactivate(entry.id, &ctx).await.unwrap();
    assert!(standby.deactivate(entry.id, &ctx).await.is_err());
    let sched = common::new_schedule_for(&state.db, &svc_name).await;
    let slot = common::free_slot(&state.db, sched.id, 14).await;
    assert!(
        standby
            .book_from_standby(Uuid::new_v4(), slot.id, &ctx)
            .await
            .is_err()
    );
    assert!(
        standby
            .book_from_standby(entry.id, slot.id, &ctx)
            .await
            .is_err()
    );
    assert!(
        standby
            .releases(now + SignedDuration::from_hours(1), now, None, 10)
            .await
            .is_err()
    );

    // Slot release with NULL service_type -> candidates returns empty vec (standby/mod.rs 414).
    let a_null = Appointment::new(Uuid::new_v4(), slot.start_datetime, slot.end_datetime);
    AppointmentRepository::create(&state.db, &a_null)
        .await
        .unwrap();
    let rel_null = Uuid::new_v4();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO slot_releases (id, slot_id, appointment_id, service_type, start_datetime, released_at, notice_days, release_class, status) \
             VALUES ($1, $2, $3, NULL, $4, now(), 5, 'early_release', 'open')",
            [
                rel_null.into(),
                slot.id.into(),
                a_null.id.into(),
                slot.start_datetime.into(),
            ],
        ))
        .await
        .unwrap();
    assert!(
        standby
            .candidates(rel_null, &CandidateFilter::default())
            .await
            .unwrap()
            .is_empty()
    );

    // BackfillService: Expired & Declined states in info() + notify during quiet hours & Pending letter.
    let p_wait = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({ "name": { "family": "Wait", "given": ["W"] } })
                    .as_object()
                    .unwrap()
                    .clone(),
            },
            &UpstreamUserContext {
                user_id: Some("t".into()),
                user_ip: None,
                user_agent: None,
            },
        )
        .await
        .unwrap()
        .id;
    let _ = standby
        .add(
            StandbyInput {
                person_id: p_wait,
                service_type: svc_name.clone(),
                short_notice_ok: true,
                language: None,
                needs_transport: false,
                phone_only: false,
            },
            &ctx,
        )
        .await
        .unwrap();
    let slot2 = common::free_slot(&state.db, sched.id, 15).await;
    let rel_ok = Uuid::new_v4();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO slot_releases (id, slot_id, appointment_id, service_type, start_datetime, released_at, notice_days, release_class, status) \
             VALUES ($1, $2, $3, $4, $5, now(), 5, 'early_release', 'open')",
            [
                rel_ok.into(),
                slot2.id.into(),
                a_null.id.into(),
                svc_name.into(),
                slot2.start_datetime.into(),
            ],
        ))
        .await
        .unwrap();
    let comm = Arc::new(
        CommunicationService::new(state.db.clone(), state.publisher.clone())
            .with_person_client(stub)
            .with_sender(DeliveryChannel::Email, Arc::new(FailingSender)),
    );
    let bf = BackfillService::new(state.db.clone(), standby, comm)
        .with_link_base(Some("https://pas.example".into()));
    let (offer, tok) = bf.offer_next(rel_ok).await.unwrap().expect("offer");
    // notify hits Ok(Pending) -> continue (line 410) because p_wait has no email address.
    let _ = bf.notify(&offer, &tok).await.unwrap();
    // Mark offer expired -> info() hits SlotOfferStatus::Expired (489).
    state
        .db
        .run(Stmt::new(
            "UPDATE slot_offers SET status = 'expired' WHERE id = $1",
            [offer.id.into()],
        ))
        .await
        .unwrap();
    assert_eq!(bf.info(&tok).await.unwrap().state, OfferState::Expired);
    // Mark offer declined -> info() hits SlotOfferStatus::Declined -> OfferState::Used (490).
    state
        .db
        .run(Stmt::new(
            "UPDATE slot_offers SET status = 'declined' WHERE id = $1",
            [offer.id.into()],
        ))
        .await
        .unwrap();
    assert_eq!(bf.info(&tok).await.unwrap().state, OfferState::Used);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn referrals_and_work_queue_closed_item_edge_cases() {
    use patient_administration_system::referrals::ReferralService;
    use patient_administration_system::waitlist::WaitlistService;
    use patient_administration_system::work_queue::WorkQueueService;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();

    // ReferralService: close & triage unknown referral (referrals/mod.rs 364, 466).
    let wl = Arc::new(WaitlistService::new(
        state.db.clone(),
        state.publisher.clone(),
    ));
    let refs = ReferralService::new(state.db.clone(), wl);
    assert!(
        refs.close_if_unchanged(Uuid::new_v4(), None, None, &ctx)
            .await
            .is_err()
    );
    assert!(
        refs.triage(Uuid::new_v4(), "returned_with_advice", "Dr A", None, &ctx)
            .await
            .is_err()
    );

    // WorkQueueService: assign on closed item -> conflict (work_queue/mod.rs 500).
    let wi_id = Uuid::new_v4();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO work_items (id, kind, source_id, person_id, queue, priority, status, due_at, opened_at, closed_at) \
             VALUES ($1, 'call', $2, $3, 'operations', 2, 'closed', now(), now(), now())",
            [wi_id.into(), Uuid::new_v4().into(), Uuid::new_v4().into()],
        ))
        .await
        .unwrap();
    let wq = WorkQueueService::new(state.db.clone());
    assert!(wq.assign(wi_id, "Clerk A", &ctx).await.is_err());
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn noshow_http_handlers_and_hl7_self_merge_edge_cases() {
    let stub = Arc::new(StubPersonClient::new());
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub.clone());
    let app = router(state.clone());
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. No-show HTTP handlers (handlers_noshow.rs lines 136, 154, 218, 246, 345).
    let ns = NoShowService::new(state.db.clone());
    ns.record_review(
        "fairness",
        "Rev F",
        "approved",
        "Verified subgroup calibration and parity thresholds across all cohorts.",
        &ctx,
    )
    .await
    .unwrap();
    ns.record_review(
        "clinical_safety",
        "Rev S",
        "approved",
        "Confirmed support-only boundary and clinical safety review sign-off.",
        &ctx,
    )
    .await
    .unwrap();
    let sched = common::new_schedule_for(&state.db, &format!("nslive-{tag}")).await;
    state
        .db
        .run(Stmt::new(
            "INSERT INTO noshow_rollout (service_type, stage, changed_by, note, live_since) \
             VALUES ($1, 'live', 'Lead', 'Going live for clinic rollout verification', now()) ON CONFLICT (service_type) DO UPDATE SET stage = 'live'",
            [sched.service_type.clone().into()],
        ))
        .await
        .unwrap();
    let slot = common::free_slot(&state.db, sched.id, 8).await;
    let appt = state
        .scheduling
        .book_slot(slot.id, Uuid::new_v4(), &ctx)
        .await
        .unwrap();

    let prev = std::env::var("PAS_NOSHOW_SCORE").ok();
    // SAFETY: serialized DB test (--test-threads=1); restored below.
    unsafe { std::env::set_var("PAS_NOSHOW_SCORE", "true") };
    let call_get = |uri: &str| {
        let app = app.clone();
        let uri = uri.to_string();
        async move {
            // A caller of its own: the no-show audits are charged to the caller's daily analytics budget, and a
            // database the tests have run on all day has spent the anonymous caller's.
            let caller = format!("wave4-{}", uuid::Uuid::new_v4());
            app.oneshot(
                Request::builder()
                    .uri(&uri)
                    .header("x-user-id", caller)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
        }
    };
    assert_eq!(
        call_get(&format!("/api/appointments/{}/noshow", appt.id)).await,
        StatusCode::OK
    );
    let rec_status = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/noshow/recalculate")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status();
    assert_eq!(rec_status, StatusCode::OK);
    assert_eq!(call_get("/api/noshow/priority-list").await, StatusCode::OK);
    assert_eq!(
        call_get("/api/noshow/priority-list?limit=0").await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        call_get(&format!("/api/noshow/for-appointments?ids={}", appt.id)).await,
        StatusCode::OK
    );
    assert_eq!(
        call_get("/api/noshow/for-appointments?ids=not-a-uuid").await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call_get("/api/noshow/evaluation?days=2").await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call_get("/api/noshow/fairness-audit?days=0").await,
        StatusCode::BAD_REQUEST
    );
    // SAFETY: restore.
    unsafe {
        match prev {
            Some(v) => std::env::set_var("PAS_NOSHOW_SCORE", v),
            None => std::env::remove_var("PAS_NOSHOW_SCORE"),
        }
    }

    // 2. HL7 ADT^A40 self-merge (same MRN in PID-3 and MRG-1 -> adt_changes.rs 554-556).
    let mrn = format!("SELF-{tag}");
    let p_self = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "identifiers": [{ "system": "HOSP", "value": mrn }],
                    "name": { "family": "Same", "given": ["Pat"] }
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            &UpstreamUserContext {
                user_id: Some("t".into()),
                user_ip: None,
                user_agent: None,
            },
        )
        .await
        .unwrap()
        .id;
    let a40_self = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A40|SELF-{tag}|P|2.5\r\
         PID|1||{mrn}^^^HOSP||Same^Pat||19850505|F\r\
         MRG|{mrn}^^^HOSP\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/merge", &a40_self).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");
    let _ = p_self;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn hl7v2_mllp_publisher_bed_referral_and_non_utf8_ack_edge_cases() {
    use patient_administration_system::referrals::{NewReferral, ReferralService};
    use patient_administration_system::streaming::hl7v2_publisher::Hl7v2MllpPublisher;
    use patient_administration_system::waitlist::WaitlistService;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let stub = Arc::new(StubPersonClient::new());
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let sched = common::new_schedule(&state.db).await;
    let p_self = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "name": { "family": "Pub", "given": ["Pat"] }
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            &UpstreamUserContext {
                user_id: Some("t".into()),
                user_ip: None,
                user_agent: None,
            },
        )
        .await
        .unwrap()
        .id;

    // 3. Hl7v2MllpPublisher: bed lookup (184), referral lookup (229), and non-UTF-8 ACK (103).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_addr = listener.local_addr().unwrap().to_string();
    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                // Send an MLLP frame containing invalid UTF-8 bytes (0xFF 0xFE).
                let _ = sock.write_all(&[0x0b, 0xff, 0xfe, 0x1c, 0x0d]).await;
            }
        }
    });
    let pub_mllp =
        Hl7v2MllpPublisher::new(state.db.clone(), peer_addr, "PAS", "EMR").with_person_client(stub);
    let (b1, _) = make_beds(&state, &format!("mp{tag}")).await;
    let adm = state.adt.admit(p_self, b1.id, &ctx).await.unwrap();
    let err1 = pub_mllp
        .publish(DomainEvent::new(
            "EncounterAdmitted",
            serde_json::json!({ "encounter_id": adm.encounter.id, "bed_id": b1.id }),
        ))
        .await
        .unwrap_err();
    assert!(err1.to_string().contains("UTF-8"), "{err1}");

    let wl = Arc::new(WaitlistService::new(
        state.db.clone(),
        state.publisher.clone(),
    ));
    let refs = ReferralService::new(state.db.clone(), wl);
    let (r_row, _) = refs
        .create(
            NewReferral {
                person_id: p_self,
                referring_worker_id: None,
                target_service: format!("mllp-{tag}"),
                reason: Some("ref".into()),
                source: "gp".into(),
                external_ref: Some(format!("EXT-{tag}")),
                received_at: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    let s_ref = common::free_slot(&state.db, sched.id, 25).await;
    let a_ref = state
        .scheduling
        .book_slot(s_ref.id, p_self, &ctx)
        .await
        .unwrap();
    state
        .db
        .run(Stmt::new(
            "UPDATE appointments SET referral_id = $2 WHERE id = $1",
            [a_ref.id.into(), r_row.id.into()],
        ))
        .await
        .unwrap();
    let err2 = pub_mllp
        .publish(DomainEvent::new(
            "AppointmentBooked",
            serde_json::json!({ "appointment_id": a_ref.id }),
        ))
        .await
        .unwrap_err();
    assert!(err2.to_string().contains("UTF-8"), "{err2}");
    srv.abort();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn hl7v2_adt_changes_no_client_and_upstream_errors_edge_cases() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    init_tracing();
    let base = common::build_state(&common::database_url().unwrap()).await;
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let pid = Uuid::new_v4();
    let src_id = Uuid::new_v4();
    let src_mrn = format!("SRC-{tag}");

    // 1. person_client = None with UUID PID -> hits unset client AE paths in A08, A29, A40.
    let mut no_client = base.clone();
    no_client.person_client = None;
    let app_none = router(no_client);
    let a08 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A08|A08N-{tag}|P|2.5\r\
         PID|1||{pid}^^^PAS||Upd^Pat||19850505|F\r"
    );
    let (_, ack) = call_hl7(&app_none, "/api/hl7/v2/update", &a08).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");
    let a29 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A23|A29N-{tag}|P|2.5\r\
         PID|1||{pid}^^^PAS||Del^Pat||19850505|F\r"
    );
    let (_, ack) = call_hl7(&app_none, "/api/hl7/v2/delete-patient", &a29).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");
    let a40 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A40|A40N-{tag}|P|2.5\r\
         PID|1||{pid}^^^PAS||Surv^Pat||19850505|F\r\
         MRG|{src_mrn}^^^HOSP\r"
    );
    let (_, ack) = call_hl7(&app_none, "/api/hl7/v2/merge", &a40).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");

    // 2. Unreachable HttpPersonClient -> hits update Err (223), delete Err (482), search Err (528).
    let dead_pc = Arc::new(
        HttpPersonClient::new(
            "http://127.0.0.1:1".into(),
            std::time::Duration::from_secs(2),
            None,
        )
        .unwrap(),
    );
    let mut st_dead = base.clone();
    st_dead.person_client = Some(dead_pc);
    let app_dead = router(st_dead);
    for (uri, msg_id, typ, extra) in [
        ("/api/hl7/v2/update", format!("A08E-{tag}"), "ADT^A08", ""),
        (
            "/api/hl7/v2/delete-patient",
            format!("A29E-{tag}"),
            "ADT^A23",
            "",
        ),
        (
            "/api/hl7/v2/merge",
            format!("A40S-{tag}"),
            "ADT^A40",
            &format!("MRG|{src_mrn}^^^HOSP\r"),
        ),
    ] {
        let msg = format!(
            "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||{typ}|{msg_id}|P|2.5\r\
             PID|1||{pid}^^^PAS||Err^Pat||19850505|F\r{extra}"
        );
        let (_, ack) = call_hl7(&app_dead, uri, &msg).await;
        assert!(ack.contains("MSA|AE|"), "{uri}: {ack}");
    }

    // 3. Mock PersonClient that answers search OK with src_id and returns 500 on merge -> line 584!
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let search_body = serde_json::json!({
        "data": [{ "id": src_id, "identifiers": [{ "value": src_mrn }] }]
    })
    .to_string();
    let mock_srv = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let body = search_body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let (code, resp_body) = if head.starts_with("GET ") {
                    (200, body)
                } else {
                    (500, r#"{"detail":"upstream merge failed"}"#.to_string())
                };
                let resp = format!(
                    "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    let merge_fail_pc = Arc::new(
        HttpPersonClient::new(
            format!("http://{addr}"),
            std::time::Duration::from_secs(2),
            None,
        )
        .unwrap(),
    );
    let mut st_mf = base;
    st_mf.person_client = Some(merge_fail_pc);
    let app_mf = router(st_mf);
    let a40_mf = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A40|A40M-{tag}|P|2.5\r\
         PID|1||{pid}^^^PAS||Surv^Pat||19850505|F\r\
         MRG|{src_mrn}^^^HOSP\r"
    );
    let (_, ack) = call_hl7(&app_mf, "/api/hl7/v2/merge", &a40_mf).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");
    mock_srv.abort();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn ladder_failed_cap_and_flaky_sender_edge_cases() {
    use patient_administration_system::communication::ladder::LadderService;
    use patient_administration_system::communication::reminders::ReminderService;
    use patient_administration_system::communication::{CommunicationService, MessageSender};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct OkSender;
    #[async_trait]
    impl MessageSender for OkSender {
        async fn send(
            &self,
            _to: &str,
            _subject: &str,
            _body: &str,
        ) -> patient_administration_system::Result<()> {
            Ok(())
        }
    }

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let sched = common::new_schedule_for(&state.db, &format!("lad7-{tag}")).await;

    // 1. Ladder MAX_FAILED_ATTEMPTS -> Delivery::Failed (406) -> StepOutcome::Failed (663-665).
    let s1 = common::free_slot_in_hours(&state.db, sched.id, 144).await;
    let a1 = state
        .scheduling
        .book_slot(s1.id, Uuid::new_v4(), &ctx)
        .await
        .unwrap();
    let comm_ok = Arc::new(
        CommunicationService::new(state.db.clone(), state.publisher.clone())
            .with_person_client(stub.clone())
            .with_sender(DeliveryChannel::Email, Arc::new(OkSender))
            .with_sender(DeliveryChannel::Sms, Arc::new(OkSender)),
    );
    let rem = ReminderService::new(state.db.clone(), comm_ok.clone());
    let tpls = rem
        .ensure_templates_named("appointment_reminder")
        .await
        .unwrap();
    let tpl_id = tpls[0].id;
    for _ in 0..6 {
        let l = GeneratedLetter {
            id: Uuid::new_v4(),
            template_id: tpl_id,
            person_id: a1.person_id,
            appointment_id: Some(a1.id),
            channel: DeliveryChannel::Email,
            rendered_subject: "sub".into(),
            rendered_body: "body".into(),
            status: LetterStatus::Failed,
            sent_at: None,
            created_at: now,
            updated_at: now,
            trigger: "reminder_ladder:main".into(),
            trigger_ref: Some(a1.id.to_string()),
            locale: Some("en-gb".into()),
        };
        LetterRepository::create_generated_letter(&state.db, &l)
            .await
            .unwrap();
    }
    let ladder = LadderService::new(state.db.clone(), comm_ok.clone());
    let rep = ladder.run_for(vec![a1], now).await.unwrap();
    assert_eq!(rep.failed, 1);

    // 2. Ladder recipient Ok(None) => continue (436): person exists in stub with no email/phone.
    let no_contact = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({ "name": { "family": "NoChan", "given": ["N"] } })
                    .as_object()
                    .unwrap()
                    .clone(),
            },
            &UpstreamUserContext {
                user_id: Some("t".into()),
                user_ip: None,
                user_agent: None,
            },
        )
        .await
        .unwrap()
        .id;
    let s2 = common::free_slot_in_hours(&state.db, sched.id, 145).await;
    let a2 = state
        .scheduling
        .book_slot(s2.id, no_contact, &ctx)
        .await
        .unwrap();
    let rep2 = ladder.run_for(vec![a2], now).await.unwrap();
    assert_eq!(rep2.skipped_no_channel, 1);

    // 3. Ladder generate_letter_for Err (489-490): 1st GET succeeds with email, 2nd GET returns 500.
    let p_flaky = Uuid::new_v4();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let flaky_srv = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let n_call = hits_srv.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf).await;
                let (code, body) = if n_call == 0 {
                    (
                        200,
                        serde_json::json!({
                            "data": { "id": p_flaky, "email": "flaky@example.test" }
                        })
                        .to_string(),
                    )
                } else {
                    (500, r#"{"detail":"transient failure"}"#.to_string())
                };
                let resp = format!(
                    "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    let flaky_pc = Arc::new(
        HttpPersonClient::new(
            format!("http://{addr}"),
            std::time::Duration::from_secs(2),
            None,
        )
        .unwrap(),
    );
    let comm_flaky = Arc::new(
        CommunicationService::new(state.db.clone(), state.publisher.clone())
            .with_person_client(flaky_pc)
            .with_sender(DeliveryChannel::Email, Arc::new(OkSender)),
    );
    let s3 = common::free_slot_in_hours(&state.db, sched.id, 146).await;
    let a3 = state
        .scheduling
        .book_slot(s3.id, p_flaky, &ctx)
        .await
        .unwrap();
    let _ = LadderService::new(state.db.clone(), comm_flaky)
        .run_for(vec![a3], now)
        .await
        .unwrap();
    flaky_srv.abort();

    // 4. BackfillService: unknown slot_id in notify (342), quiet hours skip (385), notify Err (425),
    //    duplicate open offer returns Ok(None) (311), accept already answered / expired (517, 520).
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn backfill_quiet_hours_and_accept_error_edge_cases() {
    use patient_administration_system::backfill::{BackfillService, Offer};
    use patient_administration_system::communication::{CommunicationService, MessageSender};
    use patient_administration_system::standby::{StandbyInput, StandbyService};

    struct OkSender;
    #[async_trait]
    impl MessageSender for OkSender {
        async fn send(
            &self,
            _to: &str,
            _subject: &str,
            _body: &str,
        ) -> patient_administration_system::Result<()> {
            Ok(())
        }
    }

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let no_contact = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({ "name": { "family": "BfQuiet", "given": ["B"] } })
                    .as_object()
                    .unwrap()
                    .clone(),
            },
            &UpstreamUserContext {
                user_id: Some("t".into()),
                user_ip: None,
                user_agent: None,
            },
        )
        .await
        .unwrap()
        .id;
    let comm_ok = Arc::new(
        CommunicationService::new(state.db.clone(), state.publisher.clone())
            .with_person_client(stub)
            .with_sender(DeliveryChannel::Email, Arc::new(OkSender))
            .with_sender(DeliveryChannel::Sms, Arc::new(OkSender)),
    );
    let standby = Arc::new(StandbyService::new(
        state.db.clone(),
        state.scheduling.clone(),
    ));
    let bf = BackfillService::new(state.db.clone(), standby.clone(), comm_ok)
        .with_link_base(Some("https://pas.example".into()));
    let fake_offer = Offer {
        id: Uuid::new_v4(),
        release_id: Uuid::new_v4(),
        slot_id: Uuid::new_v4(),
        person_id: no_contact,
        expires_at: now + SignedDuration::from_hours(1),
    };
    assert!(!bf.notify(&fake_offer, "tok").await.unwrap());

    let svc = format!("bf7-{tag}");
    let sc_bf = common::new_schedule_for(&state.db, &svc).await;
    let sl_bf = common::free_slot(&state.db, sc_bf.id, 10).await;
    let ap_bf = Appointment::new(Uuid::new_v4(), sl_bf.start_datetime, sl_bf.end_datetime);
    AppointmentRepository::create(&state.db, &ap_bf)
        .await
        .unwrap();
    let _ = standby
        .add(
            StandbyInput {
                person_id: no_contact,
                service_type: svc.clone(),
                short_notice_ok: true,
                language: None,
                needs_transport: false,
                phone_only: false,
            },
            &ctx,
        )
        .await
        .unwrap();
    let rel_id = Uuid::new_v4();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO slot_releases (id, slot_id, appointment_id, service_type, start_datetime, released_at, notice_days, release_class, status) \
             VALUES ($1, $2, $3, $4, $5, now(), 5, 'early_release', 'open')",
            [
                rel_id.into(),
                sl_bf.id.into(),
                ap_bf.id.into(),
                svc.into(),
                sl_bf.start_datetime.into(),
            ],
        ))
        .await
        .unwrap();
    let (offer, tok) = bf.offer_next(rel_id).await.unwrap().expect("offer");
    // Second offer_next on same open release hits ON CONFLICT -> Ok(None) (311).
    assert!(bf.offer_next(rel_id).await.unwrap().is_none());
    // Quiet hours 00:00-23:59 skips intrusive SMS channel (385).
    let prev_qh = std::env::var("PAS_QUIET_HOURS").ok();
    // SAFETY: serialized DB test (--test-threads=1); restored below.
    unsafe { std::env::set_var("PAS_QUIET_HOURS", "00:00-23:59") };
    let _ = bf.notify(&offer, &tok).await.unwrap();
    // Invalid PAS_QUIET_HOURS causes notify Err -> logged in offer_and_notify (425).
    unsafe { std::env::set_var("PAS_QUIET_HOURS", "invalid") };
    assert!(bf.notify(&offer, &tok).await.is_err());
    unsafe {
        match prev_qh {
            Some(v) => std::env::set_var("PAS_QUIET_HOURS", v),
            None => std::env::remove_var("PAS_QUIET_HOURS"),
        }
    }
    // Expire offer -> accept hits expired validation (520), then declined hits conflict (517).
    state
        .db
        .run(Stmt::new(
            "UPDATE slot_offers SET expires_at = now() - interval '1 hour' WHERE id = $1",
            [offer.id.into()],
        ))
        .await
        .unwrap();
    assert!(bf.accept(&tok, &ctx).await.is_err());
    state
        .db
        .run(Stmt::new(
            "UPDATE slot_offers SET status = 'declined' WHERE id = $1",
            [offer.id.into()],
        ))
        .await
        .unwrap();
    assert!(bf.accept(&tok, &ctx).await.is_err());
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn writeback_replay_and_suspicions_missing_stop_edge_cases() {
    use patient_administration_system::suspicions::{Profile, SuspicionService};

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. WriteBackService: rebook replay hits stored() with new_appointment_id = Some(id) (290).
    let sched = common::new_schedule_for(&state.db, &format!("wb7-{tag}")).await;
    let s1 = common::free_slot(&state.db, sched.id, 12).await;
    let s2 = common::free_slot(&state.db, sched.id, 13).await;
    let person = Uuid::new_v4();
    let appt = state
        .scheduling
        .book_slot(s1.id, person, &ctx)
        .await
        .unwrap();
    let wb = WriteBackService::new(state.db.clone(), state.scheduling.clone());
    let req = ReplyRequest {
        message_id: format!("wb7-rebook-{tag}"),
        action: ReplyAction::Rebook,
        appointment_id: appt.id,
        person_id: person,
        channel: Some("sms".into()),
        barrier_code: None,
        new_slot_id: Some(s2.id),
        modality: None,
        received_at: None,
    };
    let first = wb.apply(req.clone(), &ctx).await.unwrap();
    assert_eq!(first.status, ReplyStatus::Applied);
    assert!(first.new_appointment.is_some());
    let replay = wb.apply(req, &ctx).await.unwrap();
    assert!(replay.duplicate);
    assert!(replay.new_appointment.is_some());

    // 2. SuspicionService::stop_if_unchanged for unknown UUID hits not_found (435).
    let susp = SuspicionService::new(state.db.clone(), Arc::new(Profile::from_env()));
    assert!(
        susp.stop_if_unchanged(
            Uuid::new_v4(),
            "downgraded",
            jiff::civil::date(2026, 11, 1),
            "Dr Test",
            None,
            &ctx,
        )
        .await
        .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn inbound_lapsed_offer_and_subscriptions_ssrf_edge_cases() {
    use patient_administration_system::subscriptions::SubscriptionService;

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let sched = common::new_schedule_for(&state.db, &format!("inb7-{tag}")).await;

    // 3. InboundService: lapsed rebooking offer when patient replies "1" -> line 754.
    let p_inb = Uuid::new_v4();
    let phone = format!(
        "+447702{:06}",
        u32::from_str_radix(&tag[..5], 16).unwrap() % 900_000 + 100_000
    );
    state
        .db
        .run(Stmt::new(
            "INSERT INTO patient_communication_profiles (person_id, mobile_e164, updated_at) VALUES ($1, $2, now())",
            [p_inb.into(), phone.clone().into()],
        ))
        .await
        .unwrap();
    let tpl = LetterRepository::create_template(
        &state.db,
        &LetterTemplate::new(format!("inb7-{tag}"), "Rem".into(), "Hi".into()),
    )
    .await
    .unwrap();
    let s3 = common::free_slot(&state.db, sched.id, 14).await;
    let _s4 = common::free_slot(&state.db, sched.id, 15).await;
    let a_inb = state
        .scheduling
        .book_slot(s3.id, p_inb, &ctx)
        .await
        .unwrap();
    let l = GeneratedLetter {
        id: Uuid::new_v4(),
        template_id: tpl.id,
        person_id: p_inb,
        appointment_id: Some(a_inb.id),
        channel: DeliveryChannel::Sms,
        rendered_subject: "Rem".into(),
        rendered_body: "Reminder".into(),
        status: LetterStatus::Sent,
        sent_at: Some(now),
        created_at: now,
        updated_at: now,
        trigger: "reminder".into(),
        trigger_ref: None,
        locale: Some("en-gb".into()),
    };
    LetterRepository::create_generated_letter(&state.db, &l)
        .await
        .unwrap();
    let rebook = Arc::new(RebookService::new(
        state.db.clone(),
        state.scheduling.clone(),
    ));
    let inb = InboundService::new(
        state.db.clone(),
        Arc::new(WriteBackService::new(
            state.db.clone(),
            state.scheduling.clone(),
        )),
    )
    .with_rebooking(rebook);
    let out1 = inb
        .handle(
            InboundText {
                message_id: format!("inb7-move-{tag}"),
                carrier: Some("sms".into()),
                channel: Some("sms".into()),
                from: phone.clone(),
                body: "CHANGE".into(),
                received_at: Some(now),
            },
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(out1.outcome, TextOutcome::Asked);
    // Expire the standing rebooking offer in DB before patient replies "1" -> hits line 754!
    state
        .db
        .run(Stmt::new(
            "UPDATE rebook_offers SET expires_at = now() - interval '1 hour' WHERE appointment_id = $1",
            [a_inb.id.into()],
        ))
        .await
        .unwrap();
    let out2 = inb
        .handle(
            InboundText {
                message_id: format!("inb7-pick-{tag}"),
                carrier: Some("sms".into()),
                channel: Some("sms".into()),
                from: phone,
                body: "1".into(),
                received_at: Some(now),
            },
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(out2.outcome, TextOutcome::Rejected);

    // 4. SubscriptionService SSRF DNS check: "https://localhost./hook" resolves to 127.0.0.1 while
    //    allow_loopback is false -> hits lines 539-541!
    let subs = SubscriptionService::new(state.db.clone());
    let sub = subs
        .create(
            "appointment",
            "https://localhost./hook",
            None,
            "Admin",
            &ctx,
        )
        .await
        .unwrap();
    OutboxRepository::publish(
        &state.db,
        "AppointmentBooked",
        &serde_json::json!({ "appointment_id": a_inb.id }),
    )
    .await
    .unwrap();
    let _ = subs.tick(Timestamp::now()).await.unwrap();
    let failed_row = state
        .db
        .one(Stmt::new(
            "SELECT last_error FROM subscription_deliveries WHERE subscription_id = $1 ORDER BY created_at DESC LIMIT 1",
            [sub.id.into()],
        ))
        .await
        .unwrap();
    if let Some(r) = failed_row {
        let msg: Option<String> = r.col("last_error").unwrap();
        assert!(
            msg.as_deref().unwrap_or("").contains("private")
                || msg.as_deref().unwrap_or("").contains("resolve"),
            "{msg:?}"
        );
    }
    let _ = subs.end(sub.id, &ctx).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn scheduling_series_cancelling_and_triage_waits_edge_cases() {
    use patient_administration_system::models::appointment_series::{
        Frequency, RecurrenceEnd, RecurrenceRule,
    };
    use patient_administration_system::models::encounter::EncounterStatus;
    use patient_administration_system::scheduling::series::{CreateSeriesInput, SeriesService};
    use patient_administration_system::triage::TriageService;

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. SchedulingService::cancel_with on unknown id -> not_found (cancelling.rs 16).
    assert!(
        state
            .scheduling
            .cancel_with(
                Uuid::new_v4(),
                CancelDetails {
                    cancelled_by: CancelledBy::Patient,
                    barrier_code: None,
                    legacy_reason: None,
                },
                &ctx,
            )
            .await
            .is_err()
    );

    // 2. SeriesService::create with `until == start` on a non-matching weekday -> zero occurrences (series.rs 116-118).
    let series = SeriesService::new(state.db.clone(), state.publisher.clone());
    let start = now + SignedDuration::from_hours(48);
    let start_wd = start.to_zoned_datetime(jiff::tz::TimeZone::UTC).weekday();
    let other_wd = if start_wd == jiff::civil::Weekday::Monday {
        jiff::civil::Weekday::Tuesday
    } else {
        jiff::civil::Weekday::Monday
    };
    let err = series
        .create(
            CreateSeriesInput {
                person_id: Uuid::new_v4(),
                worker_id: None,
                service_type: format!("ser8-{tag}"),
                start_datetime: start,
                duration_minutes: 30,
                rule: RecurrenceRule {
                    frequency: Frequency::Weekly,
                    interval: 1,
                    by_weekday: Some(vec![other_wd]),
                    end: RecurrenceEnd::Until { until: start },
                },
                reason: None,
            },
            &ctx,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("zero occurrences"), "{err}");

    // 3. TriageService::record_first_contact: unknown encounter -> not_found (waits.rs 56),
    //    and cancelled emergency encounter -> validation (waits.rs 67-69).
    let triage = TriageService::new(state.db.clone());
    assert!(
        triage
            .record_first_contact(Uuid::new_v4(), "Dr A", now, now, &ctx)
            .await
            .is_err()
    );
    let mut enc = Encounter::new(Uuid::new_v4(), EncounterClass::Emergency);
    enc.status = EncounterStatus::Cancelled;
    enc.period_start = now - SignedDuration::from_mins(20);
    EncounterRepository::create(&state.db, &enc).await.unwrap();
    let err2 = triage
        .record_first_contact(enc.id, "Dr A", now, now, &ctx)
        .await
        .unwrap_err();
    assert!(err2.to_string().contains("cancelled"), "{err2}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn virtual_visits_receipts_and_template_group_edge_cases() {
    use patient_administration_system::models::appointment::{AppointmentStatus, ConversionState};
    use patient_administration_system::receipts::ReceiptService;
    use patient_administration_system::virtual_visits::{Review, VirtualVisitService};

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. VirtualVisitService: review on already-started appointment (210) + fall_back_to_phone on ended video (276).
    let past_start = now - SignedDuration::from_hours(2);
    let past_end = now - SignedDuration::from_hours(1);
    let mut a_past = Appointment::new(Uuid::new_v4(), past_start, past_end);
    a_past.status = AppointmentStatus::Booked;
    a_past.modality = Modality::Video;
    a_past.conversion_state = Some(ConversionState::PendingReview);
    AppointmentRepository::create(&state.db, &a_past)
        .await
        .unwrap();
    let vv = VirtualVisitService::new(state.db.clone());
    assert!(
        vv.review(a_past.id, Review::Confirm, &ctx)
            .await
            .unwrap_err()
            .to_string()
            .contains("already started")
    );
    assert!(
        vv.fall_back_to_phone(a_past.id, &ctx)
            .await
            .unwrap_err()
            .to_string()
            .contains("under way or still to come")
    );

    // 2. ReceiptService: detail > 200 chars (93-95) + resolve_problem note > 200 chars (216).
    let receipts = ReceiptService::new(state.db.clone());
    let long_text = "x".repeat(205);
    assert!(
        receipts
            .record(
                "carrier",
                "rcpt-1",
                Uuid::new_v4(),
                "bounced",
                Some(&long_text),
                None,
                &ctx,
            )
            .await
            .is_err()
    );
    assert!(
        receipts
            .resolve_problem(Uuid::new_v4(), "Clerk", Some(&long_text), &ctx)
            .await
            .is_err()
    );

    // 3. POST /api/letter-template-groups: empty variants (508) + empty channels defaults to Print (524).
    let app = router(state.clone());
    let post_json = |uri: &str, payload: serde_json::Value| {
        let app = app.clone();
        let uri = uri.to_string();
        async move {
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri(&uri)
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
        }
    };
    assert_eq!(
        post_json(
            "/api/letter-template-groups",
            serde_json::json!({ "name": format!("empty-{tag}"), "variants": [] })
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json(
            "/api/letter-template-groups",
            serde_json::json!({
                "name": format!("defchan-{tag}"),
                "channels": [],
                "variants": [
                    { "locale": "en-001", "subject": "Hello", "body_tera": "Hello" },
                    { "locale": "cy-001", "subject": "Helo", "body_tera": "Helo" }
                ]
            })
        )
        .await,
        StatusCode::OK
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn hl7v2_adt_upstream_errors_siu_s13_and_mllp_timeout_edge_cases() {
    use patient_administration_system::streaming::hl7v2_publisher::Hl7v2MllpPublisher;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    init_tracing();
    let base = common::build_state(&common::database_url().unwrap()).await;
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let pid_mrn = format!("PID8-{tag}");
    let src_mrn = format!("SRC8-{tag}");
    let pid_id = Uuid::new_v4();
    let src_id = Uuid::new_v4();
    let search_calls = Arc::new(AtomicUsize::new(0));
    let sc_srv = search_calls.clone();

    // 1. Mock PersonClient: GET /search succeeds for PID (so resolve_person_or_ack passes!), fails on
    //    PUT (223), DELETE (482), 4th GET /search (528), and POST /merge (584)!
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let pid_body = serde_json::json!({
        "success": true,
        "data": [{ "id": pid_id, "identifiers": [{ "system": "HOSP", "value": pid_mrn }] }]
    })
    .to_string();
    let src_body = serde_json::json!({
        "success": true,
        "data": [{ "id": src_id, "identifiers": [{ "system": "HOSP", "value": src_mrn }] }]
    })
    .to_string();
    let mock_srv = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let pb = pid_body.clone();
            let sb = src_body.clone();
            let sc = sc_srv.clone();
            let sm = src_mrn.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let first_line = head.lines().next().unwrap_or("");
                let (code, body) = if first_line.starts_with("GET ") {
                    if first_line.contains(&sm) {
                        let k = sc.fetch_add(1, Ordering::SeqCst);
                        if k == 0 {
                            (500, r#"{"detail":"search failed"}"#.to_string())
                        } else {
                            (200, sb)
                        }
                    } else {
                        (200, pb)
                    }
                } else {
                    (500, r#"{"detail":"upstream write failed"}"#.to_string())
                };
                let resp = format!(
                    "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    let pc = Arc::new(
        HttpPersonClient::new(
            format!("http://{addr}"),
            std::time::Duration::from_secs(2),
            None,
        )
        .unwrap(),
    );
    let mut st = base.clone();
    st.person_client = Some(pc);
    let app = router(st);
    for (uri, typ, mid, extra) in [
        ("/api/hl7/v2/update", "ADT^A08", format!("W8A08-{tag}"), ""),
        (
            "/api/hl7/v2/delete-patient",
            "ADT^A23",
            format!("W8A29-{tag}"),
            "",
        ),
        (
            "/api/hl7/v2/merge",
            "ADT^A40",
            format!("W8A40S-{tag}"),
            &format!("MRG|SRC8-{tag}^^^HOSP\r"),
        ),
        (
            "/api/hl7/v2/merge",
            "ADT^A40",
            format!("W8A40M-{tag}"),
            &format!("MRG|SRC8-{tag}^^^HOSP\r"),
        ),
    ] {
        let msg = format!(
            "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||{typ}|{mid}|P|2.5\r\
             PID|1||{pid_mrn}^^^HOSP||Err^Pat||19850505|F\r{extra}"
        );
        let (_, ack) = call_hl7(&app, uri, &msg).await;
        assert!(ack.contains("MSA|AE|"), "{uri}/{mid}: {ack}");
    }

    // 2. SIU^S13 with unknown appointment UUID in SCH-2 -> scheduling.rs line 147.
    let missing_appt = Uuid::new_v4();
    let s13 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||SIU^S13|W8S13-{tag}|P|2.5\r\
         SCH||{missing_appt}|||||||30|min|^^^20270601090000\r\
         PID|1||{pid_mrn}^^^HOSP||Err^Pat||19850505|F\r"
    );
    let (_, ack_s13) = call_hl7(&app, "/api/hl7/v2/schedule-reschedule", &s13).await;
    assert!(ack_s13.contains("MSA|AE|"), "{ack_s13}");
    mock_srv.abort();

    // 3. Hl7v2MllpPublisher: unmapped event hits tracing::debug! lines 156-158 and returns Ok(()).
    let pub_mllp = Hl7v2MllpPublisher::new(base.db.clone(), "127.0.0.1:1".into(), "PAS", "RECV");
    pub_mllp
        .publish(DomainEvent::new(
            "CustomUnmappedWave8Event",
            serde_json::json!({}),
        ))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn clinic_templates_and_idempotency_running_edge_cases() {
    use patient_administration_system::clinic_templates::TemplateService;

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. clinic_templates::TemplateService::set_ring_fence_if_unchanged on unknown slot -> line 588.
    let ct = TemplateService::new(state.db.clone());
    assert!(
        ct.set_ring_fence_if_unchanged(Uuid::new_v4(), true, "Lead", None, &ctx)
            .await
            .is_err()
    );

    // 2. Idempotency-Key in `processing` state -> Claimed::Running -> 409 Conflict (idempotency.rs 226).
    let raw_key = format!("idem-running-{tag}");
    let app = router(state.clone());
    let body = serde_json::json!({
        "name": format!("idem-grp-{tag}"),
        "channels": ["email"],
        "variants": [
            { "locale": "en-001", "subject": "Hi", "body_tera": "Hi" },
            { "locale": "cy-001", "subject": "Helo", "body_tera": "Helo" }
        ]
    })
    .to_string();
    let req1 = Request::builder()
        .method("POST")
        .uri("/api/letter-template-groups")
        .header("content-type", "application/json")
        .header("idempotency-key", &raw_key)
        .body(Body::from(body.clone()))
        .unwrap();
    let r1 = app.clone().oneshot(req1).await.unwrap();
    assert!(r1.status().is_success(), "first status: {}", r1.status());
    // Flip the stored row back to `processing` to simulate a concurrent in-flight request!
    state
        .db
        .run(Stmt::new(
            "UPDATE idempotency_keys SET state = 'processing' \
             WHERE created_at >= now() - interval '1 minute' AND state = 'done'",
            [],
        ))
        .await
        .unwrap();
    let req2 = Request::builder()
        .method("POST")
        .uri("/api/letter-template-groups")
        .header("content-type", "application/json")
        .header("idempotency-key", &raw_key)
        .body(Body::from(body))
        .unwrap();
    let r2 = app.oneshot(req2).await.unwrap();
    assert_eq!(r2.status(), StatusCode::CONFLICT);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn repositories_not_found_and_billing_finalize_empty_edge_cases() {
    use patient_administration_system::billing::BillingService;
    use patient_administration_system::db::repositories::appointment_series::AppointmentSeriesRepository;
    use patient_administration_system::db::repositories::coverage::CoverageRepository;
    use patient_administration_system::db::repositories::schedule::ScheduleRepository;
    use patient_administration_system::db::repositories::waitlist::WaitlistRepository;
    use patient_administration_system::models::billing::Account;
    use patient_administration_system::models::coverage::CoverageStatus;
    use patient_administration_system::models::schedule::{Schedule, ScheduleOwner};

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let missing = Uuid::new_v4();

    // 1. BedRepository not_found paths (update, update_status, set_status_unchecked -> 100%).
    let fake_bed = Bed::new(Uuid::new_v4(), "Ghost".into(), "GH1".into());
    assert!(BedRepository::update(&state.db, &fake_bed).await.is_err());
    assert!(
        BedRepository::update_status(&state.db, missing, BedStatus::Available)
            .await
            .is_err()
    );
    assert!(
        BedRepository::set_status_unchecked(&state.db, missing, BedStatus::Available)
            .await
            .is_err()
    );

    // 2. OutboxRepository missing id paths (record_failure -> 0, move_to_dead_letter -> Ok(())).
    assert_eq!(
        OutboxRepository::record_failure(&state.db, missing, "err", now)
            .await
            .unwrap(),
        0
    );
    OutboxRepository::move_to_dead_letter(&state.db, missing, "err")
        .await
        .unwrap();

    // 3. ScheduleRepository, CoverageRepository, AdmissionRepository, WaitlistRepository, SeriesRepo not_found.
    let fake_sched = Schedule::new(ScheduleOwner::Practitioner(Uuid::new_v4()), "ghost".into());
    assert!(
        ScheduleRepository::update(&state.db, &fake_sched)
            .await
            .is_err()
    );
    assert!(
        ScheduleRepository::delete(&state.db, missing)
            .await
            .is_err()
    );
    assert!(
        CoverageRepository::lock_if_current(&state.db, missing, None)
            .await
            .is_err()
    );
    assert!(
        CoverageRepository::set_status(&state.db, missing, CoverageStatus::Cancelled)
            .await
            .is_err()
    );
    assert!(
        AdmissionRepository::lock_and_bump_if_current(&state.db, missing, None)
            .await
            .is_err()
    );
    assert!(
        WaitlistRepository::lock_entry_if_current(&state.db, missing, None)
            .await
            .is_err()
    );
    assert!(
        AppointmentSeriesRepository::mark_cancelled(&state.db, missing)
            .await
            .is_err()
    );

    // 4. BillingService::finalize_invoice with non-matching charge_ids -> billing/mod.rs 224-226 (100%).
    let acct = Account::new(
        Uuid::new_v4(),
        patient_administration_system::models::Iso4217::new("EUR").unwrap(),
    );
    BillingRepository::create_account(&state.db, &acct)
        .await
        .unwrap();
    let billing = BillingService::new(state.db.clone(), state.publisher.clone());
    let err = billing
        .finalize_invoice(acct.id, vec![], &ctx)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("at least one charge"), "{err}");

    // 5. NoShowService::record_review with empty notes -> noshow/review.rs 141.
    let ns = NoShowService::new(state.db.clone());
    assert!(
        ns.record_review("fairness", "Reviewer", "approved", "   ", &ctx)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn rest_handlers_offers_waits_analytics_audit_and_hl7_bed_edge_cases() {
    use patient_administration_system::standby::{StandbyInput, StandbyService};

    init_tracing();
    let base = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let mut state = base.clone();
    state.person_client = Some(stub.clone());
    let app = router(state.clone());
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. PUT /api/analytics/demographics/{id} happy path (handlers_analytics.rs 201).
    let person_id = Uuid::new_v4();
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/analytics/demographics/{person_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "age_band": "25-34",
                        "deprivation_quintile": 3,
                        "source": "wave9"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // 2. GET /api/audit/entity bad limit (handlers_audit.rs 71) + balp underflow (153).
    let get_status = |uri: String| {
        let app = app.clone();
        async move {
            app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status()
        }
    };
    assert_eq!(
        get_status(format!(
            "/api/audit/entity?entity_type=patient&entity_id={person_id}&limit=0"
        ))
        .await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(
        get_status("/api/audit/balp?to=-9999-01-01T00:00:00Z".into())
            .await
            .is_client_error()
    );

    // 3. GET /api/appointments/{id}/lead-time happy path (handlers_waits.rs 28).
    let svc = format!("w9-{tag}");
    let sched = common::new_schedule_for(&state.db, &svc).await;
    let s1 = common::free_slot(&state.db, sched.id, 10).await;
    let appt = state
        .scheduling
        .book_slot(s1.id, person_id, &ctx)
        .await
        .unwrap();
    assert_eq!(
        get_status(format!("/api/appointments/{}/lead-time", appt.id)).await,
        StatusCode::OK
    );

    // 4. POST /api/slot-releases/{id}/offer (109) + POST /api/offer-links/{tok}/decline (66).
    let standby = StandbyService::new(state.db.clone(), state.scheduling.clone());
    let _ = standby
        .add(
            StandbyInput {
                person_id: Uuid::new_v4(),
                service_type: svc.clone(),
                short_notice_ok: true,
                language: None,
                needs_transport: false,
                phone_only: false,
            },
            &ctx,
        )
        .await
        .unwrap();
    let s2 = common::free_slot(&state.db, sched.id, 11).await;
    let rel_id = Uuid::new_v4();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO slot_releases (id, slot_id, appointment_id, service_type, start_datetime, released_at, notice_days, release_class, status) \
             VALUES ($1, $2, $3, $4, $5, now(), 5, 'early_release', 'open')",
            [
                rel_id.into(),
                s2.id.into(),
                appt.id.into(),
                svc.clone().into(),
                s2.start_datetime.into(),
            ],
        ))
        .await
        .unwrap();
    let r_off = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/slot-releases/{rel_id}/offer"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_off.status(), StatusCode::OK);
    // Create a second release via BackfillService so we have the raw token for POST /decline.
    let s3 = common::free_slot(&state.db, sched.id, 12).await;
    let rel2 = Uuid::new_v4();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO slot_releases (id, slot_id, appointment_id, service_type, start_datetime, released_at, notice_days, release_class, status) \
             VALUES ($1, $2, $3, $4, $5, now(), 5, 'early_release', 'open')",
            [
                rel2.into(),
                s3.id.into(),
                appt.id.into(),
                svc.into(),
                s3.start_datetime.into(),
            ],
        ))
        .await
        .unwrap();
    let (_, tok) = state
        .backfill
        .offer_next(rel2)
        .await
        .unwrap()
        .expect("offer");
    let r_dec = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/offer-links/{tok}/decline"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_dec.status(), StatusCode::OK);

    // 5. HL7 ADT^A01 with unknown bed code in PV1-3.3 -> handlers_hl7v2/adt.rs line 175.
    let a01_bad_bed = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A01|W9BED-{tag}|P|2.5\r\
         PID|1||MRN9-{tag}^^^HOSP||Bed^Miss||19850505|F\r\
         PV1|1|I|WARD^RM^NO-SUCH-BED-{tag}\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/admit", &a01_bad_bed).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn upstream_clients_truncated_body_sender_audit_and_expired_proposal_edge_cases() {
    use patient_administration_system::communication::{LogSmsProvider, MessageSender, SmsSender};
    use patient_administration_system::db::entities::audit_log;
    use patient_administration_system::scheduling::ihe::FindQuery;
    use patient_administration_system::upstream::{HttpWorkerClient, WorkerClient};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let up_ctx = UpstreamUserContext {
        user_id: Some("t".into()),
        user_ip: None,
        user_agent: None,
    };

    // 1. Truncated-body mock TCP server: declares Content-Length: 500 then closes immediately.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let trunc_srv = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 500\r\nconnection: close\r\n\r\n{")
                    .await;
            });
        }
    });
    let pc_trunc = HttpPersonClient::new(
        format!("http://{addr}"),
        std::time::Duration::from_secs(2),
        None,
    )
    .unwrap();
    assert!(pc_trunc.get(Uuid::new_v4(), &up_ctx).await.is_err());
    assert!(pc_trunc.bulk_export("json", &up_ctx).await.is_err());
    assert!(
        pc_trunc
            .bulk_import("application/json", b"[]".to_vec(), &up_ctx)
            .await
            .is_err()
    );
    let wc_trunc = HttpWorkerClient::new(
        format!("http://{addr}"),
        std::time::Duration::from_secs(2),
        None,
    )
    .unwrap();
    assert!(wc_trunc.get(Uuid::new_v4(), &up_ctx).await.is_err());
    assert!(wc_trunc.export(Uuid::new_v4(), &up_ctx).await.is_err());
    trunc_srv.abort();

    // 2. Unreachable HttpPersonClient: bulk_export + bulk_import transport errors (http.rs 121, 278).
    let pc_dead = HttpPersonClient::new(
        "http://127.0.0.1:1".into(),
        std::time::Duration::from_secs(2),
        None,
    )
    .unwrap();
    assert!(pc_dead.bulk_export("json", &up_ctx).await.is_err());
    assert!(
        pc_dead
            .bulk_import("application/json", b"[]".to_vec(), &up_ctx)
            .await
            .is_err()
    );

    // 3. SmsSender::send (communication/sender.rs 46-48 -> 100%).
    SmsSender(Arc::new(LogSmsProvider))
        .send("+447700900111", "Sub", "Body")
        .await
        .unwrap();

    // 4. audit_export::to_audit_event with entity_type = "slot" (audit_export/mod.rs 112).
    let row = audit_log::Model {
        id: Uuid::new_v4(),
        entity_type: "slot".into(),
        entity_id: Uuid::new_v4(),
        action: "create".into(),
        user_id: Some("u".into()),
        user_ip: None,
        user_agent: None,
        old_value: None,
        new_value: None,
        reason_code: None,
        context: None,
        at: now,
    };
    let ev = patient_administration_system::audit_export::to_audit_event(&row, Some("pas"));
    assert_eq!(ev["resourceType"], "AuditEvent");

    // 5. Hold an expired proposal -> ihe.rs line 289.
    let sched = common::new_schedule(&state.db).await;
    let slot = common::free_slot(&state.db, sched.id, 22).await;
    let props = state
        .scheduling
        .find_proposals(
            &FindQuery {
                patient: Uuid::new_v4(),
                start: slot.start_datetime - SignedDuration::from_hours(1),
                end: slot.end_datetime + SignedDuration::from_hours(1),
                practitioner: None,
                location: None,
                count: 5,
            },
            now,
            &ctx,
        )
        .await
        .unwrap();
    assert!(
        state
            .scheduling
            .hold_proposal(
                props[0].id,
                now + SignedDuration::from_hours(2),
                SignedDuration::from_mins(10),
                &ctx,
            )
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave10_rest_handlers_happy_and_nil_id_paths() {
    use patient_administration_system::models::consent::{Consent, ConsentType};
    use patient_administration_system::models::coverage::Coverage;

    init_tracing();
    let mut state = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let print_person = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "name": { "family": "Print", "given": ["P"] },
                    "addresses": [{ "line": ["1 Main St"], "city": "Town", "postal_code": "AA1 1AA" }]
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            &UpstreamUserContext {
                user_id: Some("t".into()),
                user_ip: None,
                user_agent: None,
            },
        )
        .await
        .unwrap()
        .id;
    state.printing = Arc::new(
        patient_administration_system::printing::PrintService::new(state.db.clone())
            .with_person_client(stub),
    );
    let app = router(state.clone());
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let today = now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
    let person = Uuid::new_v4();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    let send_json = |method: &str, uri: String, body: serde_json::Value| {
        let app = app.clone();
        let method = method.to_string();
        async move {
            app.oneshot(
                Request::builder()
                    .method(method.as_str())
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
        }
    };

    // 1. POST /api/patients/{id}/consents with id = nil -> handlers_consent.rs 39 (100%).
    let mut consent = Consent::new(person, ConsentType::DataProcessing, today);
    consent.id = Uuid::nil();
    assert_eq!(
        send_json(
            "POST",
            format!("/api/patients/{person}/consents"),
            serde_json::to_value(&consent).unwrap()
        )
        .await,
        StatusCode::OK
    );

    // 2. POST /api/coverages with id = nil -> handlers_coverage.rs 40 (100%).
    let mut cov = Coverage::new(person, "Test Payer", "POL-123");
    cov.id = Uuid::nil();
    assert_eq!(
        send_json(
            "POST",
            "/api/coverages".into(),
            serde_json::to_value(&cov).unwrap()
        )
        .await,
        StatusCode::OK
    );

    // 3. GET /api/slots/{id}/attendees -> handlers_group_sessions.rs 76 (100%).
    let sched = common::new_schedule_for(&state.db, &format!("w10-{tag}")).await;
    let s1 = common::free_slot(&state.db, sched.id, 10).await;
    let r_att = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/slots/{}/attendees", s1.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_att.status(), StatusCode::OK);

    // 4. POST /api/print-batches (JSON) -> handlers_print.rs 110 (100%).
    let p_tpl = LetterRepository::create_template(
        &state.db,
        &LetterTemplate::new(format!("prt-{tag}"), "S".into(), "B".into()),
    )
    .await
    .unwrap();
    let p_letter = GeneratedLetter {
        id: Uuid::new_v4(),
        template_id: p_tpl.id,
        person_id: print_person,
        appointment_id: None,
        channel: DeliveryChannel::Print,
        rendered_subject: "Sub".into(),
        rendered_body: "Body".into(),
        status: LetterStatus::Pending,
        sent_at: None,
        created_at: now,
        updated_at: now,
        trigger: "manual".into(),
        trigger_ref: None,
        locale: Some("en-001".into()),
    };
    LetterRepository::create_generated_letter(&state.db, &p_letter)
        .await
        .unwrap();
    assert_eq!(
        send_json(
            "POST",
            "/api/print-batches".into(),
            serde_json::json!({ "limit": 5, "created_by": "Clerk" })
        )
        .await,
        StatusCode::OK
    );

    // 5. GET /api/rtt/{pathway_id}/breaching -> handlers_waitlist.rs 347 (100%).
    let pw = state
        .rtt
        .start(person, format!("w10-{tag}"), &ctx)
        .await
        .unwrap();
    let r_br = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/rtt/{}/breaching", pw.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_br.status(), StatusCode::OK);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave10_reply_link_rebook_and_call_outcome_happy_paths() {
    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let ctx = UserContext::system();
    let person = Uuid::new_v4();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let sched = common::new_schedule_for(&state.db, &format!("w10l-{tag}")).await;
    let s1 = common::free_slot(&state.db, sched.id, 10).await;
    let s2 = common::free_slot(&state.db, sched.id, 11).await;
    let send_json = |uri: String, body: serde_json::Value| {
        let app = app.clone();
        async move {
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
        }
    };

    // POST /api/reply-links/{tok}/rebook (130) + POST /api/staff-call-tasks/{id}/outcome (194) -> handlers_links.rs 100%.
    let appt = state
        .scheduling
        .book_slot(s1.id, person, &ctx)
        .await
        .unwrap();
    let tok = patient_administration_system::reply_links::mint(
        &state.db,
        appt.id,
        person,
        appt.start_datetime,
    )
    .await
    .unwrap();
    let _ = state
        .reply_links
        .act(&tok, LinkAction::Reschedule, false, &ctx)
        .await
        .unwrap();
    assert_eq!(
        send_json(
            format!("/api/reply-links/{tok}/rebook"),
            serde_json::json!({ "slot_id": s2.id })
        )
        .await,
        StatusCode::OK
    );
    let task_id = Uuid::new_v4();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO staff_call_tasks (id, appointment_id, person_id, reason, due_at) \
             VALUES ($1, $2, $3, 'silent', now())",
            [task_id.into(), appt.id.into(), person.into()],
        ))
        .await
        .unwrap();
    assert_eq!(
        send_json(
            format!("/api/staff-call-tasks/{task_id}/outcome"),
            serde_json::json!({ "outcome": "reached" })
        )
        .await,
        StatusCode::OK
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave10_rest_handlers_error_paths_batch() {
    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let id = Uuid::new_v4();

    let call = |method: &str, uri: &str, body: Option<serde_json::Value>| {
        let app = app.clone();
        let method = method.to_string();
        let uri = uri.to_string();
        async move {
            let mut b = Request::builder().method(method.as_str()).uri(&uri);
            let req = match body {
                Some(v) => {
                    b = b.header("content-type", "application/json");
                    b.body(Body::from(v.to_string())).unwrap()
                }
                None => b.body(Body::empty()).unwrap(),
            };
            app.oneshot(req).await.unwrap().status()
        }
    };

    // 1. POST /api/payments bad currency -> handlers_billing.rs 188 (100%).
    assert!(
        call(
            "POST",
            "/api/payments",
            Some(serde_json::json!({
                "invoice_id": id,
                "money": { "amount": "10.00", "currency": "XX" },
                "method": "card"
            }))
        )
        .await
        .is_client_error()
    );
    // 2. GET /api/identity-proofings/{subject}/check invalid -> handlers_identity.rs 145 (100%).
    assert!(
        call(
            "GET",
            &format!("/api/identity-proofings/%20/check?person_id={id}"),
            None
        )
        .await
        .is_client_error()
    );
    // 3. POST /api/write-back/ivr/press unknown token -> handlers_ivr.rs 77 (100%).
    assert!(
        call(
            "POST",
            "/api/write-back/ivr/press",
            Some(serde_json::json!({ "token": "bad-tok", "state": "menu", "digit": "1" }))
        )
        .await
        .is_client_error()
    );
    // 4. GET /api/proxy/patients/{id}/appointments without proxy -> handlers_proxy.rs 209 (100%).
    assert!(
        call(
            "GET",
            &format!("/api/proxy/patients/{id}/appointments"),
            None
        )
        .await
        .is_client_error()
    );
    // 5. POST /api/appointments/{id}/rebook without If-Match -> handlers_scheduling.rs 499.
    assert!(
        call(
            "POST",
            &format!("/api/appointments/{id}/rebook"),
            Some(serde_json::json!({ "new_slot_id": Uuid::new_v4() }))
        )
        .await
        .is_client_error()
    );
    // 6. POST /api/appointment-series duration_minutes=0 -> handlers_series.rs 64 (100%).
    assert!(
        call(
            "POST",
            "/api/appointment-series",
            Some(serde_json::json!({
                "person_id": id,
                "service_type": "s",
                "start_datetime": "2027-06-01T09:00:00Z",
                "duration_minutes": 0,
                "rule": { "frequency": "daily", "interval": 1, "end": { "kind": "count", "count": 2 } }
            }))
        )
        .await
        .is_client_error()
    );
    // 7, 8b, 9, 10: GET/DELETE error paths (standby 196, suspicions 269, tolerance 119, triage 174).
    for (method, uri) in [
        ("GET", "/api/slot-releases?to=-9999-01-01T00:00:00Z"),
        (
            "GET",
            "/api/suspicions/report?from=2027-01-01T00:00:00Z&to=2026-01-01T00:00:00Z",
        ),
        ("DELETE", "/api/tolerances/dna_rate?service=a&ward=b"),
        ("GET", "/api/triage/waits?to=-9999-01-01T00:00:00Z"),
    ] {
        assert!(call(method, uri, None).await.is_client_error(), "{uri}");
    }
    // 8a. POST /api/referrals/{id}/suspicions -> handlers_suspicions.rs 103.
    assert!(
        call(
            "POST",
            &format!("/api/referrals/{id}/suspicions"),
            Some(serde_json::json!({
                "condition": "cancer",
                "suspected_on": "2026-11-01",
                "suspected_by": "Dr X"
            }))
        )
        .await
        .is_client_error()
    );
    // 11. PUT /api/letter-templates/{id}/whatsapp-approval -> handlers_whatsapp.rs 115 (100%).
    assert!(
        call(
            "PUT",
            &format!("/api/letter-templates/{id}/whatsapp-approval"),
            Some(serde_json::json!({ "provider_template_id": "tpl1", "approved_by": "Lead" }))
        )
        .await
        .is_client_error()
    );
    // 12. POST /api/write-back/batch empty -> handlers_writeback.rs 86 (100%).
    assert!(
        call(
            "POST",
            "/api/write-back/batch",
            Some(serde_json::json!({ "replies": [] }))
        )
        .await
        .is_client_error()
    );
    // 13. PAS_ANALYTICS_K=bad -> handlers_follow_up_delay.rs 90 & handlers_pifu.rs 316 (both 100%).
    let prev = std::env::var("PAS_ANALYTICS_K").ok();
    // SAFETY: serialized DB test (--test-threads=1); restored immediately below.
    unsafe { std::env::set_var("PAS_ANALYTICS_K", "bad") };
    let s_fd = call("GET", "/api/reports/follow-up-delay", None).await;
    assert!(s_fd.is_client_error() || s_fd.is_server_error(), "{s_fd}");
    let s_pifu = call("GET", "/api/reports/pifu", None).await;
    assert!(
        s_pifu.is_client_error() || s_pifu.is_server_error(),
        "{s_pifu}"
    );
    unsafe {
        match prev {
            Some(v) => std::env::set_var("PAS_ANALYTICS_K", v),
            None => std::env::remove_var("PAS_ANALYTICS_K"),
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave10_hl7_batch_redact_billing_and_list_validation_edge_cases() {
    init_tracing();
    let base = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let mut state = base;
    state.person_client = Some(stub);
    let app = router(state.clone());
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. hl7v2::batch::parse_batch without MSH/BHS/FHS -> batch.rs 139-141 (100%).
    assert!(patient_administration_system::hl7v2::batch::parse_batch("ZZZ|1|2\r").is_err());

    // 2. hl7v2::redact::redact with empty segment -> redact.rs 29 (100%).
    let red = patient_administration_system::hl7v2::redact::redact(
        "MSH|^~\\&|A|B|C|D\r\rPID|1||12345||Doe^Jane",
    );
    assert!(red.contains("MSH|"));

    // 3. POST /api/hl7/v2/dft (DFT^P03 with no FT1 segments) -> handlers_hl7v2/billing.rs 155 (100%).
    let dft = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||DFT^P03|W10DFT-{tag}|P|2.5\r\
         PID|1||MRN10-{tag}^^^HOSP||Bill^Empty||19850505|F\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/dft", &dft).await;
    assert!(ack.contains("MSA|AE|"), "{ack}");

    // 4. ListValidationService::decide & reinstate on unknown item -> decision.rs 47, 111.
    assert!(
        state
            .list_validation
            .decide(
                Uuid::new_v4(),
                Uuid::new_v4(),
                "keep",
                "Clinician",
                Some("note"),
                &ctx,
            )
            .await
            .is_err()
    );
    assert!(
        state
            .list_validation
            .reinstate(Uuid::new_v4(), Uuid::new_v4(), "Clinician", &ctx)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave11_batch_dedupe_env_review_needs_review_and_tolerance_edge_cases() {
    use patient_administration_system::hl7v2::dedupe::{Claim, Key, claim};
    use patient_administration_system::needs_review::NeedsReviewService;
    use patient_administration_system::tolerance::{Limits, Scope, ToleranceService};

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. hl7v2::batch::parse_batch with trailer-only input -> batch.rs 139-141 (100%).
    assert!(patient_administration_system::hl7v2::batch::parse_batch("BTS|0\r").is_err());

    // 2. hl7v2::dedupe::claim on a 'done' row with ack_code = NULL -> Claim::Unfinished (dedupe.rs 123).
    let parsed = patient_administration_system::hl7v2::parse_message(&format!(
        "MSH|^~\\&|W11APP|W11FAC|PAS|FAC|20270501120000||ADT^A01|CTRL-{tag}|P|2.5\r"
    ))
    .unwrap();
    let key = Key::of(&patient_administration_system::hl7v2::ack::Inbound::of(
        &parsed,
    ))
    .unwrap();
    assert!(matches!(claim(&state.db, &key).await.unwrap(), Claim::New));
    state
        .db
        .run(Stmt::new(
            "UPDATE hl7_inbound_messages SET state = 'done', ack_code = NULL \
             WHERE sending_app = 'W11APP' AND sending_facility = 'W11FAC'",
            [],
        ))
        .await
        .unwrap();
    assert!(matches!(
        claim(&state.db, &key).await.unwrap(),
        Claim::Unfinished
    ));

    // 3. config::env::validate() with invalid PAS_HOLIDAYS -> config/env.rs 34 (100%).
    let prev_hol = std::env::var("PAS_HOLIDAYS").ok();
    // SAFETY: serialized DB test (--test-threads=1); restored immediately below.
    unsafe { std::env::set_var("PAS_HOLIDAYS", "not-a-date") };
    assert!(patient_administration_system::config::env::validate().is_err());
    unsafe {
        match prev_hol {
            Some(v) => std::env::set_var("PAS_HOLIDAYS", v),
            None => std::env::remove_var("PAS_HOLIDAYS"),
        }
    }

    // 4. NoShowService::record_review with rejected + blank notes -> noshow/review.rs 141.
    let ns = NoShowService::new(state.db.clone());
    assert!(
        ns.record_review("fairness", "Reviewer", "rejected", "   ", &ctx)
            .await
            .is_err()
    );

    // 5. NeedsReviewService::due at Timestamp::MIN -> needs_review/mod.rs 88 (100%).
    let nr = NeedsReviewService::new(state.db.clone());
    assert!(nr.due(Timestamp::MIN, 1, 10i64).await.is_err());

    // 6. ToleranceService::set twice for same scope -> tolerance/settings.rs 107.
    let tol = ToleranceService::new(state.db.clone());
    let scope = Scope::from_parts(Some(&format!("tol11-{tag}")), None).unwrap();
    let lim = Limits {
        target: 0.05,
        tolerance: 0.10,
        escalate_beyond: 0.15,
    };
    tol.set("did_not_attend_rate", &scope, lim, "Lead", "first", &ctx)
        .await
        .unwrap();
    tol.set("did_not_attend_rate", &scope, lim, "Lead", "second", &ctx)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave11_repos_payment_error_and_hl7_transfer_missing_bed_edge_cases() {
    use patient_administration_system::models::appointment::AppointmentStatus;

    init_tracing();
    let base = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let mut state = base;
    state.person_client = Some(stub.clone());
    let app = router(state.clone());
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. POST /api/payments with bad flattened amount_currency -> handlers_billing.rs 188 (100%).
    let r_pay = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/payments")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "invoice_id": Uuid::new_v4(),
                        "amount_value": "10.00",
                        "amount_currency": "XX",
                        "method": "card"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_pay.status(), StatusCode::BAD_REQUEST);

    // 2. AppointmentRepository: list_by_practitioner (121) + set_status_and_reason (149, 159 -> 100%).
    let by_prac = AppointmentRepository::list_by_practitioner(
        &state.db,
        Uuid::new_v4(),
        now,
        now + SignedDuration::from_hours(1),
    )
    .await
    .unwrap();
    assert!(by_prac.is_empty());
    assert!(
        AppointmentRepository::set_status_and_reason(
            &state.db,
            Uuid::new_v4(),
            AppointmentStatus::Cancelled,
            None,
        )
        .await
        .unwrap()
        .is_none()
    );
    let sched = common::new_schedule_for(&state.db, &format!("w11-{tag}")).await;
    let s1 = common::free_slot(&state.db, sched.id, 10).await;
    let appt = state
        .scheduling
        .book_slot(s1.id, Uuid::new_v4(), &ctx)
        .await
        .unwrap();
    let upd = AppointmentRepository::set_status_and_reason(
        &state.db,
        appt.id,
        AppointmentStatus::Arrived,
        None,
    )
    .await
    .unwrap()
    .expect("updated");
    assert_eq!(upd.status, AppointmentStatus::Arrived);

    // 3. HL7 ADT^A02 (/api/hl7/v2/transfer) for admitted patient with unknown bed in PV1-3.3 -> adt.rs 175.
    let mrn = format!("TR11-{tag}");
    let p_tr = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "identifiers": [{ "system": "HOSP", "value": mrn }],
                    "name": { "family": "Move", "given": ["M"] }
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            &UpstreamUserContext {
                user_id: Some("t".into()),
                user_ip: None,
                user_agent: None,
            },
        )
        .await
        .unwrap()
        .id;
    let (b1, _) = make_beds(&state, &format!("tr{tag}")).await;
    let _ = state.adt.admit(p_tr, b1.id, &ctx).await.unwrap();
    let a02 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A02|W11A02-{tag}|P|2.5\r\
         PID|1||{mrn}^^^HOSP||Move^M||19850505|F\r\
         PV1|1|I|WARD^RM^NO-BED-{tag}\r"
    );
    let (_, ack) = call_hl7(&app, "/api/hl7/v2/transfer", &a02).await;
    assert!(ack.contains("bed in PV1-3.3 not found"), "{ack}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave12_adt_cancel_no_ba_transport_ihe_expired_book_and_delete_errors() {
    use patient_administration_system::scheduling::ihe::FindQuery;
    use patient_administration_system::upstream::{HttpWorkerClient, WorkerClient};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let up_ctx = UpstreamUserContext {
        user_id: Some("t".into()),
        user_ip: None,
        user_agent: None,
    };

    // 1. PAS_TIMEZONE=UTC covers domain/src/inbound/messages.rs line 34 (100%).
    let prev_tz = std::env::var("PAS_TIMEZONE").ok();
    // SAFETY: serialized DB test (--test-threads=1); restored immediately below.
    unsafe { std::env::set_var("PAS_TIMEZONE", "UTC") };
    let _ = patient_administration_system::inbound::messages::timezone();
    unsafe {
        match prev_tz {
            Some(v) => std::env::set_var("PAS_TIMEZONE", v),
            None => std::env::remove_var("PAS_TIMEZONE"),
        }
    }

    // 2. cancel_admission when no active bed_assignment exists -> adt/admission.rs 379 (100%).
    let (b1, _) = make_beds(&state, &format!("cnb{tag}")).await;
    let enc = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
    EncounterRepository::create(&state.db, &enc).await.unwrap();
    let adm = Admission::new(enc.id, b1.id);
    AdmissionRepository::create(&state.db, &adm).await.unwrap();
    let _ = state
        .adt
        .cancel_admission(adm.id, Some("mistake"), &ctx)
        .await
        .unwrap();

    // 3. TransportService: duplicate on_confirmed hits ON CONFLICT (408) + cancel with provider_ref=None (512).
    let stub = Arc::new(StubPersonClient::new());
    let p_tr = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "name": { "family": "Ride", "given": ["R"] },
                    "addresses": [{ "line": ["1 Main St"], "city": "Town", "postal_code": "AA1 1AA" }]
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
    let sched = common::new_schedule_for(&state.db, &format!("tr12-{tag}")).await;
    let s1 = common::free_slot(&state.db, sched.id, 14).await;
    let appt = state.scheduling.book_slot(s1.id, p_tr, &ctx).await.unwrap();
    let tr = TransportService::new(state.db.clone(), Some(Arc::new(LoggingTransportClient)))
        .with_person_client(stub);
    state
        .db
        .run(Stmt::new(
            "UPDATE appointments SET confirmed_at = now() WHERE id = $1",
            [appt.id.into()],
        ))
        .await
        .unwrap();
    tr.set_eligible(p_tr, "Clerk", "mobility", &ctx)
        .await
        .unwrap();
    tr.record_consent(p_tr, "Clerk", "portal", &ctx)
        .await
        .unwrap();
    state
        .db
        .run(Stmt::new(
            "INSERT INTO transport_bookings (id, appointment_id, person_id, status) \
             VALUES ($1, $2, $3, 'booked')",
            [Uuid::new_v4().into(), appt.id.into(), p_tr.into()],
        ))
        .await
        .unwrap();
    // Already booked -> no-op on_confirmed, then cancel with provider_ref = NULL -> None => Ok(()) (line 512).
    tr.on_confirmed(appt.id).await.unwrap();
    tr.on_cancelled(appt.id).await.unwrap();

    // 4. book_proposal on an expired 'proposed' row -> scheduling/ihe.rs 289.
    let s2 = common::free_slot(&state.db, sched.id, 15).await;
    let props = state
        .scheduling
        .find_proposals(
            &FindQuery {
                patient: Uuid::new_v4(),
                start: s2.start_datetime - SignedDuration::from_hours(1),
                end: s2.end_datetime + SignedDuration::from_hours(1),
                practitioner: None,
                location: None,
                count: 5,
            },
            now,
            &ctx,
        )
        .await
        .unwrap();
    assert!(
        state
            .scheduling
            .book_proposal(props[0].id, now + SignedDuration::from_hours(2), &ctx)
            .await
            .is_err()
    );

    // 5. send_envelope_unit transport + truncated-500-body errors in HttpPersonClient (121, 130) & HttpWorkerClient (192).
    let pc_dead = HttpPersonClient::new(
        "http://127.0.0.1:1".into(),
        std::time::Duration::from_secs(2),
        None,
    )
    .unwrap();
    assert!(pc_dead.delete(Uuid::new_v4(), &up_ctx).await.is_err());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let trunc_500 = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 500 Internal Server Error\r\ncontent-type: application/json\r\ncontent-length: 500\r\nconnection: close\r\n\r\n{")
                    .await;
            });
        }
    });
    let pc_t = HttpPersonClient::new(
        format!("http://{addr}"),
        std::time::Duration::from_secs(2),
        None,
    )
    .unwrap();
    let wc_t = HttpWorkerClient::new(
        format!("http://{addr}"),
        std::time::Duration::from_secs(2),
        None,
    )
    .unwrap();
    assert!(pc_t.delete(Uuid::new_v4(), &up_ctx).await.is_err());
    assert!(wc_t.delete(Uuid::new_v4(), &up_ctx).await.is_err());
    trunc_500.abort();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave13_fhir_r4_schedule_owner_analytics_budget_hl7_pid_and_min_ts_edge_cases() {
    use patient_administration_system::referrals::{NewReferral, ReferralService};
    use patient_administration_system::waitlist::WaitlistService;

    init_tracing();
    let base = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    let mut state = base;
    state.person_client = Some(stub.clone());
    let app = router(state.clone());
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. GET /fhir/r4/ServiceRequest/{id} on real referral -> api/fhir/r4.rs 268 (100%).
    let wl = Arc::new(WaitlistService::new(
        state.db.clone(),
        state.publisher.clone(),
    ));
    let refs = ReferralService::new(state.db.clone(), wl);
    let (r_row, _) = refs
        .create(
            NewReferral {
                person_id: Uuid::new_v4(),
                referring_worker_id: None,
                target_service: format!("sr13-{tag}"),
                reason: Some("check".into()),
                source: "gp".into(),
                external_ref: None,
                received_at: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    let fhir_app = patient_administration_system::api::fhir::routes::router(state.clone());
    let r_sr = fhir_app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/fhir/r4/ServiceRequest/{}", r_row.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_sr.status(), StatusCode::OK);

    // 2. PUT /fhir/Schedule/{id} with actor -> api/fhir/handlers/schedules.rs 388.
    let sched = common::new_schedule_for(&state.db, &format!("sc13-{tag}")).await;
    let r_sc = fhir_app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/fhir/Schedule/{}", sched.id))
                .header("content-type", "application/fhir+json")
                .body(Body::from(
                    serde_json::json!({
                        "resourceType": "Schedule",
                        "actor": [{ "reference": format!("Practitioner/{}", Uuid::new_v4()) }],
                        "active": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_sc.status(), StatusCode::OK);

    // 3. PAS_ANALYTICS_QUERY_BUDGET=bad -> handlers_analytics.rs 75 & 151 (100%).
    let prev_b = std::env::var("PAS_ANALYTICS_QUERY_BUDGET").ok();
    // SAFETY: serialized DB test (--test-threads=1); restored immediately below.
    unsafe { std::env::set_var("PAS_ANALYTICS_QUERY_BUDGET", "bad") };
    for uri in [
        "/api/analytics/appointment-outcomes?group_by=specialty",
        "/api/analytics/refill-rates?group_by=specialty",
    ] {
        let st = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status();
        assert!(st.is_client_error() || st.is_server_error(), "{uri}: {st}");
    }
    unsafe {
        match prev_b {
            Some(v) => std::env::set_var("PAS_ANALYTICS_QUERY_BUDGET", v),
            None => std::env::remove_var("PAS_ANALYTICS_QUERY_BUDGET"),
        }
    }

    // 4. HL7 PID without MRN (handlers_hl7v2/mod.rs 140) + search hit without identifiers (162 -> 100%).
    let no_mrn = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A08|W13NM-{tag}|P|2.5\r\
         PID|1||||NoMrn^Pat||19850505|F\r"
    );
    let (_, ack_nm) = call_hl7(&app, "/api/hl7/v2/update", &no_mrn).await;
    assert!(ack_nm.contains("MSA|AE|"), "{ack_nm}");
    let _ = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "name": { "family": format!("MRN13-{tag}"), "given": ["NoId"] }
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            &UpstreamUserContext {
                user_id: Some("t".into()),
                user_ip: None,
                user_agent: None,
            },
        )
        .await
        .unwrap();
    let reg = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||ADT^A04|W13ID-{tag}|P|2.5\r\
         PID|1||MRN13-{tag}^^^HOSP||WithId^Pat||19850505|F\r"
    );
    let (_, ack_id) = call_hl7(&app, "/api/hl7/v2/register", &reg).await;
    assert!(ack_id.contains("MSA|AA|"), "{ack_id}");

    // 5. Minimum valid jiff::Timestamp (-009999-01-01T00:00:00Z) hits time::minus underflow in
    //    handlers_audit.rs 153, handlers_standby.rs 196, and handlers_triage.rs 174!
    let min_ts = jiff::Timestamp::MIN.to_string();
    for uri in [
        format!("/api/audit/balp?to={min_ts}"),
        format!("/api/slot-releases?to={min_ts}"),
        format!("/api/triage/waits?to={min_ts}"),
    ] {
        let st = app
            .clone()
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status();
        assert!(st.is_client_error(), "{uri}: {st}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave14_repos_metrics_experiments_ladder_and_validation_edge_cases() {
    use patient_administration_system::communication::ladder::LadderService;
    use patient_administration_system::db::repositories::encounter::EncounterRepository;
    use patient_administration_system::db::repositories::letter::LetterRepository;
    use patient_administration_system::db::repositories::slot::SlotRepository;
    use patient_administration_system::experiments;
    use patient_administration_system::hl7v2::pid_translation::parse_hl7_datetime;
    use patient_administration_system::jobs::Outcome;
    use patient_administration_system::metrics::{JobHealth, job_finished, job_health_at};
    use patient_administration_system::models::encounter::{
        Encounter, EncounterClass, EncounterStatus,
    };
    use patient_administration_system::models::schedule::{Slot, SlotStatus};

    init_tracing();
    let state = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let now = Timestamp::now();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. EncounterRepository: update (31) and not_found branches (99, 130, 154 -> 100%).
    let mut enc = Encounter::new(Uuid::new_v4(), EncounterClass::Outpatient);
    EncounterRepository::create(&state.db, &enc).await.unwrap();
    enc.reason = Some(format!("w14-{tag}"));
    let updated_enc = EncounterRepository::update(&state.db, &enc).await.unwrap();
    assert_eq!(updated_enc.reason.as_deref(), enc.reason.as_deref());
    assert!(
        EncounterRepository::set_status(&state.db, Uuid::new_v4(), EncounterStatus::Arrived)
            .await
            .is_err()
    );
    assert!(
        EncounterRepository::set_class(&state.db, Uuid::new_v4(), EncounterClass::Inpatient)
            .await
            .is_err()
    );
    assert!(
        EncounterRepository::set_status_unchecked(
            &state.db,
            Uuid::new_v4(),
            EncounterStatus::InProgress,
        )
        .await
        .is_err()
    );

    // 2. LetterRepository: lock_template_if_current / update_template missing (71, 89 -> 100%).
    assert!(
        LetterRepository::lock_template_if_current(&state.db, Uuid::new_v4(), None)
            .await
            .is_err()
    );
    let missing_tpl = LetterTemplate::new(format!("w14-miss-{tag}"), "S".into(), "B".into());
    assert!(
        LetterRepository::update_template(&state.db, &missing_tpl)
            .await
            .is_err()
    );

    // 3. SlotRepository: find_free_in_range (40) + missing update_status/update/delete (55, 90, 109 -> 100%).
    let sched = common::new_schedule_for(&state.db, &format!("w14-slot-{tag}")).await;
    let slot = common::free_slot(&state.db, sched.id, 10).await;
    let found = SlotRepository::find_free_in_range(
        &state.db,
        sched.id,
        slot.start_datetime - jiff::SignedDuration::from_hours(1),
        slot.end_datetime + jiff::SignedDuration::from_hours(1),
    )
    .await
    .unwrap();
    assert!(found.iter().any(|s| s.id == slot.id));
    assert!(
        SlotRepository::update_status(&state.db, Uuid::new_v4(), SlotStatus::Busy)
            .await
            .is_err()
    );
    let missing_slot = Slot::new(sched.id, slot.start_datetime, slot.end_datetime);
    assert!(
        SlotRepository::update(&state.db, &missing_slot)
            .await
            .is_err()
    );
    assert!(
        SlotRepository::delete(&state.db, Uuid::new_v4())
            .await
            .is_err()
    );

    // 4. metrics: JobHealth::Stalled.as_str() (56) and finished-without-register Off (138 -> 100%).
    assert_eq!(JobHealth::Stalled.as_str(), "stalled");
    let unreg_job = format!("w14_unregistered_{tag}");
    job_finished(&unreg_job, Outcome::Ran);
    assert_eq!(job_health_at(&unreg_job, now.as_second()), JobHealth::Off);

    // 5. hl7v2::pid_translation::parse_hl7_datetime unexpected length (328).
    assert!(parse_hl7_datetime("202601").is_none());

    // 6. experiments::resolve_name with active experiment lacking variants (84 -> 100%).
    let exp_id = Uuid::new_v4();
    let exp_tpl = format!("w14-empty-exp-{tag}");
    state
        .db
        .run(Stmt::new(
            "INSERT INTO message_experiments (id, template_name, started_by) VALUES ($1, $2, 'Tester')",
            [exp_id.into(), exp_tpl.clone().into()],
        ))
        .await
        .unwrap();
    let resolved = experiments::resolve_name(&state.db, Uuid::new_v4(), &exp_tpl)
        .await
        .unwrap();
    assert_eq!(resolved, exp_tpl);

    // 7. LadderService::run_once with empty steps hits default 7-day fallback (511).
    let ladder =
        LadderService::new(state.db.clone(), state.communication.clone()).with_steps(vec![]);
    let _ = ladder.run_once(now).await.unwrap();

    // 8. ListValidationService::mark_asked with unknown campaign/item hits read::item not_found (107 -> 100%).
    assert!(
        state
            .list_validation
            .mark_asked(Uuid::new_v4(), Uuid::new_v4(), "Nurse", "sms", &ctx)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn wave14_interpreter_confirm_s13_overflow_export_csv_and_webhook_edge_cases() {
    use hmac::{Hmac, KeyInit, Mac};
    use patient_administration_system::db::row::RowExt;
    use patient_administration_system::upstream::{
        PersonClient, PersonCreate, UserContext as UpstreamUserContext,
    };
    use sha2::Sha256;

    init_tracing();
    let mut state = common::build_state(&common::database_url().unwrap()).await;
    let stub = Arc::new(StubPersonClient::new());
    state.person_client = Some(stub.clone());
    let app = router(state.clone());
    let ctx = UserContext::system();
    let tag = &Uuid::new_v4().simple().to_string()[..8];

    // 1. Interpreter confirm happy path (handlers_interpreter.rs 114-116 -> 100%).
    let person = Uuid::new_v4();
    let st_need = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/patients/{person}/interpreter-need"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "kind": "bsl", "recorded_by": "Clerk" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
        .status();
    assert_eq!(st_need, StatusCode::OK);
    let sched = common::new_schedule_for(&state.db, &format!("w14-int-{tag}")).await;
    let slot = common::free_slot(&state.db, sched.id, 11).await;
    let appt = state
        .scheduling
        .book_slot(slot.id, person, &ctx)
        .await
        .unwrap();
    let req_row = state
        .db
        .one(Stmt::new(
            "SELECT id FROM interpreter_requests WHERE appointment_id = $1 LIMIT 1",
            [appt.id.into()],
        ))
        .await
        .unwrap()
        .expect("booking for patient with interpreter need should create request");
    let req_id: Uuid = req_row.col("id").unwrap();
    let st_conf = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/interpreter-requests/{req_id}/confirm"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "confirmed_by": "Desk",
                        "booking_ref": format!("INT-{tag}")
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
        .status();
    assert_eq!(st_conf, StatusCode::OK);

    // 2. HL7 SIU^S13 schedule-reschedule with SCH-11 near Timestamp::MAX + SCH-9=60 (scheduling.rs 126).
    let mrn = format!("MRN14-{tag}");
    let _ = stub
        .create(
            PersonCreate {
                fields: serde_json::json!({
                    "name": { "family": format!("S13-{tag}"), "given": ["Overflow"] },
                    "identifiers": [{ "type": "mrn", "value": mrn }]
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            &UpstreamUserContext {
                user_id: Some("t".into()),
                user_ip: None,
                user_agent: None,
            },
        )
        .await
        .unwrap();
    let s13 = format!(
        "MSH|^~\\&|SYS|FAC|PAS|FAC|20270501120000||SIU^S13|W14S13-{tag}|P|2.5\r\
         SCH|P1|{}||||||review||60|min|99991231235900\r\
         PID|1||{mrn}^^^HOSP||S13^Overflow||19850505|F\r",
        appt.id
    );
    let (_, ack_s13) = call_hl7(&app, "/api/hl7/v2/schedule-reschedule", &s13).await;
    assert!(ack_s13.contains("MSA|AE|"), "{ack_s13}");

    // 3. Export patients CSV exercises export_records csv filter closure (patients.rs 302 -> 100%).
    let st_csv = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/patients/export.csv")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status();
    assert_eq!(st_csv, StatusCode::OK);

    // 4. Signed malformed JSON to person-merged webhook hits webhooks.rs 404 (100%).
    let prev_secret = std::env::var("PERSON_SERVICE_WEBHOOK_SECRET").ok();
    let secret = "w14-webhook-secret";
    unsafe { std::env::set_var("PERSON_SERVICE_WEBHOOK_SECRET", secret) };
    let bad_body = b"{not-valid-json";
    let mut mac = <Hmac<Sha256>>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(bad_body);
    let hex_sig: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let resp_wh = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/upstream/person-merged")
                .header("content-type", "application/json")
                .header("x-upstream-signature", format!("sha256={hex_sig}"))
                .body(Body::from(&bad_body[..]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_wh.status(), StatusCode::BAD_REQUEST);
    unsafe {
        match prev_secret {
            Some(v) => std::env::set_var("PERSON_SERVICE_WEBHOOK_SECRET", v),
            None => std::env::remove_var("PERSON_SERVICE_WEBHOOK_SECRET"),
        }
    }
}
