//! NEW-5: interpreting needs and interpreter requests. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use jiff::{SignedDuration, Timestamp};
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::interpreter::InterpreterService;
use patient_administration_system::models::appointment::CancellationReason;
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

async fn requests(
    db: &patient_administration_system::db::sql::Pool,
    appointment: Uuid,
) -> Vec<(String, String)> {
    db.all(Stmt::new(
        "SELECT kind, status FROM interpreter_requests WHERE appointment_id = $1",
        [appointment.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|r| (r.col("kind").unwrap(), r.col("status").unwrap()))
    .collect()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn booking_raises_one_request_and_cancelling_cancels_it() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let svc = InterpreterService::new(state.db.clone());
    let schedule = common::new_schedule(&state.db).await.id;
    let needs = Uuid::new_v4();
    let none = Uuid::new_v4();
    svc.set_need(needs, Some("spoken"), Some("pl"), "Receptionist", &sys())
        .await
        .unwrap();

    let slot = common::free_slot(&state.db, schedule, 5).await;
    let a = state
        .scheduling
        .book_slot(slot.id, needs, &sys())
        .await
        .unwrap();
    assert_eq!(
        requests(&state.db, a.id).await,
        vec![("spoken".to_string(), "requested".to_string())]
    );

    let other = common::free_slot(&state.db, schedule, 6).await;
    let b = state
        .scheduling
        .book_slot(other.id, none, &sys())
        .await
        .unwrap();
    assert!(
        requests(&state.db, b.id).await.is_empty(),
        "no need recorded: no request"
    );

    state
        .scheduling
        .cancel(a.id, CancellationReason::PatientRequest, &sys())
        .await
        .unwrap();
    assert_eq!(
        requests(&state.db, a.id).await,
        vec![("spoken".to_string(), "cancelled".to_string())]
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_day_before_list_shows_an_unconfirmed_interpreter_until_someone_confirms_it() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let svc = InterpreterService::new(state.db.clone());
    let schedule = common::new_schedule(&state.db).await.id;
    let person = Uuid::new_v4();
    svc.set_need(person, Some("bsl"), None, "Receptionist", &sys())
        .await
        .unwrap();
    let tomorrow = state
        .scheduling
        .book_slot(
            common::free_slot(&state.db, schedule, 1).await.id,
            person,
            &sys(),
        )
        .await
        .unwrap();
    let later = state
        .scheduling
        .book_slot(
            common::free_slot(&state.db, schedule, 3).await.id,
            person,
            &sys(),
        )
        .await
        .unwrap();

    let listed = |rows: &[patient_administration_system::interpreter::UnconfirmedRequest],
                  id: Uuid| { rows.iter().any(|r| r.appointment_id == id) };
    let soon = svc
        .unconfirmed(Timestamp::now(), SignedDuration::from_hours(36), 501)
        .await
        .unwrap();
    assert!(
        listed(&soon, tomorrow.id),
        "tomorrow's unconfirmed interpreter is listed"
    );
    assert!(
        !listed(&soon, later.id),
        "three days ahead is not on the day-before list"
    );

    let request = soon
        .iter()
        .find(|r| r.appointment_id == tomorrow.id)
        .unwrap()
        .request_id;
    assert!(
        svc.confirm(request, " ", None, Timestamp::now(), &sys())
            .await
            .is_err(),
        "a named person"
    );
    svc.confirm(
        request,
        "Clinic coordinator",
        Some("WITS-12345"),
        Timestamp::now(),
        &sys(),
    )
    .await
    .unwrap();
    assert!(!listed(
        &svc.unconfirmed(Timestamp::now(), SignedDuration::from_hours(36), 501)
            .await
            .unwrap(),
        tomorrow.id
    ));
    assert!(
        svc.confirm(
            request,
            "Clinic coordinator",
            None,
            Timestamp::now(),
            &sys()
        )
        .await
        .is_err(),
        "confirmed once"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_need_says_a_language_only_for_a_spoken_interpreter() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let svc = InterpreterService::new(state.db.clone());
    let p = Uuid::new_v4();
    for (kind, language, by) in [
        (Some("spoken"), None, "Receptionist"),
        (Some("spoken"), Some("x"), "Receptionist"),
        (Some("sign"), Some("a\nb"), "Receptionist"),
        (Some("bsl"), Some("en"), "Receptionist"),
        (Some("sign"), None, "Receptionist"),
        (None, Some("pl"), "Receptionist"),
        (Some("deafblind"), None, "  "),
    ] {
        assert!(
            svc.set_need(p, kind, language, by, &sys()).await.is_err(),
            "{kind:?} {language:?} {by:?}"
        );
    }
    svc.set_need(p, Some("deafblind"), None, "Receptionist", &sys())
        .await
        .unwrap();
    svc.set_need(p, None, None, "Receptionist", &sys())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn cancelling_or_rebooking_after_confirm_preserves_audit_history() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let svc = InterpreterService::new(state.db.clone());
    let schedule = common::new_schedule(&state.db).await.id;
    let person = Uuid::new_v4();
    svc.set_need(person, Some("spoken"), Some("cy"), "Receptionist", &sys())
        .await
        .unwrap();

    // 1. Confirm -> cancel keeps confirmation fields on the cancelled row.
    let s1 = common::free_slot(&state.db, schedule, 4).await;
    let a1 = state
        .scheduling
        .book_slot(s1.id, person, &sys())
        .await
        .unwrap();
    let req_id: Uuid = state
        .db
        .one(Stmt::new(
            "SELECT id FROM interpreter_requests WHERE appointment_id = $1",
            [a1.id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("id")
        .unwrap();
    let confirmed_at = Timestamp::now();
    svc.confirm(
        req_id,
        "Coordinator A",
        Some("REF-100"),
        confirmed_at,
        &sys(),
    )
    .await
    .unwrap();
    state
        .scheduling
        .cancel(a1.id, CancellationReason::PatientRequest, &sys())
        .await
        .unwrap();

    let row = state
        .db
        .one(Stmt::new(
            "SELECT status, confirmed_by, booking_ref, confirmed_at IS NOT NULL AS has_at \
             FROM interpreter_requests WHERE id = $1",
            [req_id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.col::<String>("status").unwrap(), "cancelled");
    assert_eq!(row.col::<String>("confirmed_by").unwrap(), "Coordinator A");
    assert_eq!(row.col::<String>("booking_ref").unwrap(), "REF-100");
    assert!(row.col::<bool>("has_at").unwrap());

    // 2. Confirm -> rebook cancels old request cleanly and raises a new requested one.
    let s2 = common::free_slot(&state.db, schedule, 8).await;
    let s3 = common::free_slot(&state.db, schedule, 10).await;
    let a2 = state
        .scheduling
        .book_slot(s2.id, person, &sys())
        .await
        .unwrap();
    let req2: Uuid = state
        .db
        .one(Stmt::new(
            "SELECT id FROM interpreter_requests WHERE appointment_id = $1",
            [a2.id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("id")
        .unwrap();
    svc.confirm(
        req2,
        "Coordinator B",
        Some("REF-200"),
        Timestamp::now(),
        &sys(),
    )
    .await
    .unwrap();
    let (_cancelled, rebooked) = state.scheduling.rebook(a2.id, s3.id, &sys()).await.unwrap();
    assert_eq!(
        requests(&state.db, a2.id).await,
        vec![("spoken".to_string(), "cancelled".to_string())]
    );
    assert_eq!(
        requests(&state.db, rebooked.id).await,
        vec![("spoken".to_string(), "requested".to_string())]
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn series_and_hl7_s12_bookings_raise_and_cancel_interpreter_requests() {
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use patient_administration_system::models::appointment_series::{
        Frequency, RecurrenceEnd, RecurrenceRule,
    };
    use patient_administration_system::scheduling::series::{CreateSeriesInput, SeriesService};
    use patient_administration_system::upstream::{StubPersonClient, StubWorkerClient};
    use std::sync::Arc;
    use tower::ServiceExt;

    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(StubPersonClient::new()))
        .with_worker_client(Arc::new(StubWorkerClient::new()));
    let svc = InterpreterService::new(state.db.clone());

    // 1. Recurring series raises one request per occurrence; cancelling series cancels all.
    let p_series = Uuid::new_v4();
    svc.set_need(p_series, Some("bsl"), None, "Receptionist", &sys())
        .await
        .unwrap();
    let series_svc = SeriesService::new(state.db.clone(), state.publisher.clone());
    let start = Timestamp::now() + SignedDuration::from_hours(48);
    let created = series_svc
        .create(
            CreateSeriesInput {
                person_id: p_series,
                worker_id: None,
                service_type: "cardiology".into(),
                start_datetime: start,
                duration_minutes: 30,
                rule: RecurrenceRule {
                    frequency: Frequency::Weekly,
                    interval: 1,
                    end: RecurrenceEnd::Count { count: 2 },
                    by_weekday: None,
                },
                reason: Some("Follow-up".into()),
            },
            &sys(),
        )
        .await
        .unwrap();
    assert_eq!(created.appointments.len(), 2);
    for occ in &created.appointments {
        assert_eq!(
            requests(&state.db, occ.id).await,
            vec![("bsl".to_string(), "requested".to_string())]
        );
    }
    let first_req: Uuid = state
        .db
        .one(Stmt::new(
            "SELECT id FROM interpreter_requests WHERE appointment_id = $1",
            [created.appointments[0].id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("id")
        .unwrap();
    svc.confirm(
        first_req,
        "Coordinator C",
        Some("REF-SER"),
        Timestamp::now(),
        &sys(),
    )
    .await
    .unwrap();
    series_svc
        .cancel(
            created.series.id,
            CancellationReason::ProviderRequest,
            &sys(),
        )
        .await
        .unwrap();
    for occ in &created.appointments {
        assert_eq!(
            requests(&state.db, occ.id).await,
            vec![("bsl".to_string(), "cancelled".to_string())]
        );
    }

    // 2. HL7 SIU^S12 creates a booking that triggers on_booked inside the same transaction.
    let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
    let mrn = format!("MRN-{tag}");
    let router = patient_administration_system::api::rest::router(state.clone());
    let post_s12 = |msg_id: &str, when: &str| {
        let body = format!(
            "MSH|^~\\&|EMR-{tag}|WARDS|PAS|HOSP|20261207120000||SIU^S12|{msg_id}|P|2.5\r\
             SCH|P-{when}||||||visit||30|min|^^^{when}\r\
             PID|1||{mrn}^^^HOSP^MR||Lovelace^Ada||19900115|F\r"
        );
        router.clone().oneshot(
            Request::post("/api/hl7/v2/schedule-book")
                .header("content-type", "application/hl7-v2")
                .body(Body::from(body))
                .unwrap(),
        )
    };
    let resp1 = post_s12(&Uuid::new_v4().simple().to_string(), "20271201093000")
        .await
        .unwrap();
    let ack1 =
        String::from_utf8(to_bytes(resp1.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    assert!(ack1.contains("|AA|"), "first S12 should succeed: {ack1}");
    let first_appt = (0..ack1.len().saturating_sub(35))
        .find_map(|i| ack1.get(i..i + 36).and_then(|s| Uuid::parse_str(s).ok()))
        .expect("UUID in S12 ACK");
    let p_hl7: Uuid = state
        .db
        .one(Stmt::new(
            "SELECT person_id FROM appointments WHERE id = $1",
            [first_appt.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("person_id")
        .unwrap();

    svc.set_need(p_hl7, Some("deafblind"), None, "Receptionist", &sys())
        .await
        .unwrap();
    let resp2 = post_s12(&Uuid::new_v4().simple().to_string(), "20271202093000")
        .await
        .unwrap();
    let ack2 =
        String::from_utf8(to_bytes(resp2.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    assert!(ack2.contains("|AA|"), "second S12 should succeed: {ack2}");
    let second_appt = (0..ack2.len().saturating_sub(35))
        .find_map(|i| ack2.get(i..i + 36).and_then(|s| Uuid::parse_str(s).ok()))
        .expect("UUID in second S12 ACK");
    assert_eq!(
        requests(&state.db, second_appt).await,
        vec![("deafblind".to_string(), "requested".to_string())]
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn named_sign_languages_follow_booking_rescheduling_need_changes_and_cancellation() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let svc = InterpreterService::new(state.db.clone());
    let schedule = common::new_schedule(&state.db).await.id;
    let person = Uuid::new_v4();

    // Record a named sign language (Irish Sign Language, ISO 639-3 `isg`), trimming whitespace.
    let stored = svc
        .set_need(person, Some("sign"), Some(" isg "), "Receptionist", &sys())
        .await
        .unwrap();
    assert_eq!(
        stored,
        (
            Some(patient_administration_system::interpreter::InterpreterKind::Sign),
            Some("isg".to_string())
        )
    );

    let s1 = common::free_slot(&state.db, schedule, 1).await;
    let s2 = common::free_slot(&state.db, schedule, 2).await;
    let a1 = state
        .scheduling
        .book_slot(s1.id, person, &sys())
        .await
        .unwrap();

    // Unconfirmed list carries kind = sign and language = isg.
    let soon = svc
        .unconfirmed(Timestamp::now(), SignedDuration::from_hours(48), 501)
        .await
        .unwrap();
    let req = soon
        .iter()
        .find(|r| r.appointment_id == a1.id)
        .expect("sign-language request on unconfirmed list");
    assert_eq!(req.kind.as_str(), "sign");
    assert_eq!(req.language.as_deref(), Some("isg"));

    // Confirm, then rebook (reschedule): old isg booking is cancelled and queued in to_cancel; new visit asks for isg.
    svc.confirm(
        req.request_id,
        "Coordinator",
        Some("SIGN-ISG-1"),
        Timestamp::now(),
        &sys(),
    )
    .await
    .unwrap();
    let (_cancelled, moved) = state.scheduling.rebook(a1.id, s2.id, &sys()).await.unwrap();
    let to_cancel: Vec<_> = common::every_page(|r| svc.to_cancel(Timestamp::now(), r))
        .await
        .into_iter()
        .filter(|c| c.person_id == person)
        .collect();
    assert_eq!(to_cancel.len(), 1);
    assert_eq!(to_cancel[0].kind.as_str(), "sign");
    assert_eq!(to_cancel[0].language.as_deref(), Some("isg"));
    assert_eq!(to_cancel[0].booking_ref.as_deref(), Some("SIGN-ISG-1"));

    // Confirm the moved visit, then switch to another named sign language (`ase`): reopens request and queues isg to cancel.
    let moved_req_id: Uuid = state
        .db
        .one(Stmt::new(
            "SELECT id FROM interpreter_requests WHERE appointment_id = $1",
            [moved.id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("id")
        .unwrap();
    svc.confirm(
        moved_req_id,
        "Coordinator",
        Some("SIGN-ISG-2"),
        Timestamp::now(),
        &sys(),
    )
    .await
    .unwrap();
    svc.set_need(person, Some("sign"), Some("ase"), "Receptionist", &sys())
        .await
        .unwrap();
    let row = state
        .db
        .one(Stmt::new(
            "SELECT kind, language, status FROM interpreter_requests WHERE appointment_id = $1",
            [moved.id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.col::<String>("kind").unwrap(), "sign");
    assert_eq!(
        row.col::<Option<String>>("language").unwrap().as_deref(),
        Some("ase")
    );
    assert_eq!(row.col::<String>("status").unwrap(), "requested");

    // Cancelling the appointment cancels the `ase` request; legacy `bsl` still works unchanged.
    state
        .scheduling
        .cancel(moved.id, CancellationReason::PatientRequest, &sys())
        .await
        .unwrap();
    assert_eq!(
        requests(&state.db, moved.id).await,
        vec![("sign".to_string(), "cancelled".to_string())]
    );
    svc.set_need(person, Some("bsl"), None, "Receptionist", &sys())
        .await
        .unwrap();
}
