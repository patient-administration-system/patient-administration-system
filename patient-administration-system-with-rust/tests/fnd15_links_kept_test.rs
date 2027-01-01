//! What one change must carry with it (audit 2026-12-22): a series cancelled as its visits are (FND-15), a referral and
//! its waiting-list entry that follow the appointment (FND-21, FND-23), an interpreter for a need recorded later
//! (FND-88), a phone or video visit that is moved (FND-89), and rides cut off half-way (FND-85).
//! Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use async_trait::async_trait;
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::Result;
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Param, Stmt};
use patient_administration_system::interpreter::InterpreterService;
use patient_administration_system::models::appointment::{
    Appointment, AppointmentStatus, BarrierCode, CancellationReason, Modality,
};
use patient_administration_system::models::appointment_series::{
    Frequency, RecurrenceEnd, RecurrenceRule,
};
use patient_administration_system::models::waitlist::Priority;
use patient_administration_system::referrals::NewReferral;
use patient_administration_system::scheduling::series::CreateSeriesInput;
use patient_administration_system::suspicions::{NewSuspicion, Profile, SuspicionService, today};
use patient_administration_system::transport::{
    NoRide, TransportClient, TransportConfirmation, TransportRequest,
};
use patient_administration_system::upstream::{Person, StubPersonClient};
use patient_administration_system::virtual_visits::Review;
use patient_administration_system::writeback::{ReplyAction, ReplyRequest};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

/// Keeps the rides it is asked for, and those cancelled.
#[derive(Default)]
struct Rides {
    asked: Mutex<Vec<Uuid>>,
    cancelled: Mutex<Vec<String>>,
}

#[async_trait]
impl TransportClient for Rides {
    async fn book(&self, req: &TransportRequest) -> Result<TransportConfirmation> {
        self.asked.lock().unwrap().push(req.reference);
        Ok(TransportConfirmation {
            provider_ref: format!("prov-{}", req.reference),
            window_start: req.appointment_start - SignedDuration::from_mins(80),
            window_end: req.appointment_start - SignedDuration::from_mins(50),
        })
    }
    async fn cancel(&self, provider_ref: &str) -> Result<()> {
        self.cancelled.lock().unwrap().push(provider_ref.into());
        Ok(())
    }
}

/// One patient and one clinic of their own.
struct W {
    s: AppState,
    rides: Arc<Rides>,
    person: Uuid,
    service: String,
    schedule: Uuid,
}

async fn world() -> W {
    let person = Uuid::new_v4();
    let people = Arc::new(StubPersonClient::new());
    let mut data = serde_json::Map::new();
    data.insert(
        "addresses".into(),
        serde_json::json!([{ "line": ["1 High Street"], "city": "Lyon" }]),
    );
    people.insert(Person { id: person, data });
    let rides = Arc::new(Rides::default());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(people)
        .with_transport_client(rides.clone());
    let service = format!("svc-{}", Uuid::new_v4());
    let schedule = common::new_schedule_for(&s.db, &service).await.id;
    W {
        s,
        rides,
        person,
        service,
        schedule,
    }
}

impl W {
    async fn slot(&self, days: i64) -> Uuid {
        common::free_slot(&self.s.db, self.schedule, days).await.id
    }

    async fn book(&self, days: i64) -> Appointment {
        let slot = self.slot(days).await;
        self.s
            .scheduling
            .book_slot(slot, self.person, &sys())
            .await
            .unwrap()
    }

    async fn run(&self, sql: &'static str, params: Vec<Param>) {
        self.s.db.run(Stmt::new(sql, params)).await.unwrap();
    }

    /// The first column of the only row, as text.
    async fn text(&self, sql: &'static str, id: Uuid) -> String {
        let row = self.s.db.one(Stmt::new(sql, [id.into()])).await.unwrap();
        row.expect("a row").col("v").unwrap()
    }

    async fn referral(&self) -> Uuid {
        let new = NewReferral {
            person_id: self.person,
            source: "gp".into(),
            external_ref: None,
            target_service: self.service.clone(),
            reason: None,
            referring_worker_id: None,
            received_at: None,
        };
        self.s.referrals.create(new, &sys()).await.unwrap().0.id
    }

    async fn referral_status(&self, id: Uuid) -> String {
        self.text("SELECT status AS v FROM referrals WHERE id = $1", id)
            .await
    }

    async fn entry(&self, referral: Uuid) -> String {
        self.text(
            "SELECT status || ' ' || priority AS v FROM waitlist_entries WHERE referral_id = $1",
            referral,
        )
        .await
    }

    async fn reply(&self, a: Uuid, action: ReplyAction, modality: Option<Modality>) {
        let r = ReplyRequest {
            message_id: format!("m-{}", Uuid::new_v4()),
            action,
            appointment_id: a,
            person_id: self.person,
            channel: Some("sms".into()),
            barrier_code: modality.map(|_| BarrierCode::CannotTravel),
            new_slot_id: None,
            modality,
            received_at: None,
        };
        let r = self.s.writeback.apply(r, &sys()).await.unwrap();
        assert_eq!(r.reject_reason, None);
    }

    async fn entitle(&self) {
        let t = &self.s.transport;
        t.set_eligible(self.person, "Dr A", "criteria met", &sys())
            .await
            .unwrap();
        t.record_consent(self.person, "Nurse B", "lawful basis", &sys())
            .await
            .unwrap();
    }

    fn asked(&self) -> usize {
        self.rides.asked.lock().unwrap().len()
    }

    /// Run the job until it has nothing left to do: another test's rides may be ahead of ours.
    async fn settle(&self) {
        for _ in 0..50 {
            if self.s.transport.settle().await.unwrap() == Default::default() {
                return;
            }
        }
        panic!("the job never finishes");
    }

    /// The rides of this appointment that the list shows staff.
    async fn not_booked(&self, a: Uuid) -> Vec<NoRide> {
        common::every_page(|rows| self.s.transport.not_booked(rows))
            .await
            .into_iter()
            .filter(|n| n.appointment_id == a)
            .map(|n| n.status)
            .collect()
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn cancelling_a_series_cancels_each_visit_to_come_and_no_other() {
    let w = world().await;
    let input = CreateSeriesInput {
        person_id: w.person,
        worker_id: None,
        service_type: w.service.clone(),
        start_datetime: Timestamp::now() + SignedDuration::from_hours(240),
        duration_minutes: 30,
        rule: RecurrenceRule {
            frequency: Frequency::Weekly,
            interval: 1,
            end: RecurrenceEnd::Count { count: 3 },
            by_weekday: None,
        },
        reason: None,
    };
    let made = w.s.series.create(input, &sys()).await.unwrap();
    let ids: Vec<Uuid> = made.appointments.iter().map(|a| a.id).collect();
    // The first visit was yesterday, and nobody has said yet whether the patient came. The second has a ride.
    w.run(
        "UPDATE appointments SET start_datetime = now() - interval '1 day', \
         end_datetime = now() - interval '23 hours' WHERE id = $1",
        vec![ids[0].into()],
    )
    .await;
    w.entitle().await;
    w.reply(ids[1], ReplyAction::Confirm, None).await;
    assert_eq!(w.asked(), 1);

    let done =
        w.s.series
            .cancel(made.series.id, CancellationReason::PatientRequest, &sys())
            .await
            .unwrap();
    let of = |id: Uuid| done.appointments.iter().find(|a| a.id == id).unwrap();
    assert_eq!(of(ids[0]).status, AppointmentStatus::Booked, "it is past");
    for id in &ids[1..] {
        assert_eq!(of(*id).status, AppointmentStatus::Cancelled);
        assert_eq!(common::audit_count(&w.s.db, *id, "cancel").await, 1);
        let events = "SELECT count(*)::text AS v FROM outbox_events WHERE event_type = 'AppointmentCancelled' \
                      AND payload::text LIKE '%' || $1::uuid::text || '%'";
        assert_eq!(w.text(events, *id).await, "1");
        let notice =
            "SELECT coalesce(notice_days::text, 'none') AS v FROM appointments WHERE id = $1";
        assert_ne!(w.text(notice, *id).await, "none", "it was in good time");
    }
    assert_eq!(w.rides.cancelled.lock().unwrap().len(), 1, "and its ride");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_referral_follows_the_appointment_booked_from_it() {
    let w = world().await;
    // Booked with no waiting-list entry, then cancelled: received again, and it can be booked again.
    let plain = w.referral().await;
    w.slot(5).await;
    let a =
        w.s.referrals
            .book_first_available(plain, &sys())
            .await
            .unwrap()
            .appointment;
    assert_eq!(w.referral_status(plain).await, "booked");
    let reason = CancellationReason::PatientRequest;
    w.s.scheduling.cancel(a.id, reason, &sys()).await.unwrap();
    assert_eq!(w.referral_status(plain).await, "received");
    assert_eq!(common::audit_count(&w.s.db, plain, "reopened").await, 1);

    // On the waiting list, booked from the referral: the entry is booked too, and both go back together.
    let listed = w.referral().await;
    w.s.referrals
        .waitlist(listed, Priority::Routine, &sys())
        .await
        .unwrap();
    let b =
        w.s.referrals
            .book_first_available(listed, &sys())
            .await
            .unwrap()
            .appointment;
    assert_eq!(w.referral_status(listed).await, "booked");
    assert_eq!(w.entry(listed).await, "booked routine");

    // A move keeps both booked.
    let to = w.slot(9).await;
    let (_, moved) = w.s.scheduling.rebook(b.id, to, &sys()).await.unwrap();
    assert_eq!(w.referral_status(listed).await, "booked");
    assert_eq!(w.entry(listed).await, "booked routine");

    // Missed: waiting again.
    w.run(
        "UPDATE appointments SET start_datetime = now() - interval '2 hours', \
         end_datetime = now() - interval '1 hour' WHERE id = $1",
        vec![moved.id.into()],
    )
    .await;
    w.s.scheduling.mark_no_show(moved.id, &sys()).await.unwrap();
    assert_eq!(w.referral_status(listed).await, "waitlisted");
    assert_eq!(w.entry(listed).await, "waiting routine");

    // Booked from the list this time: the referral is booked, and the appointment names it.
    let entry: Uuid = w
        .text(
            "SELECT id::text AS v FROM waitlist_entries WHERE referral_id = $1",
            listed,
        )
        .await
        .parse()
        .unwrap();
    let slot = w.slot(12).await;
    let c =
        w.s.scheduling
            .book_for_entry(entry, slot, &sys())
            .await
            .unwrap();
    assert_eq!(w.referral_status(listed).await, "booked");
    let named = "SELECT referral_id::text AS v FROM appointments WHERE id = $1";
    assert_eq!(w.text(named, c.id).await, listed.to_string());

    // A closed referral stays closed when its appointment is cancelled.
    w.s.referrals.close(listed, None, &sys()).await.unwrap();
    w.s.scheduling.cancel(c.id, reason, &sys()).await.unwrap();
    assert_eq!(w.referral_status(listed).await, "closed");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_suspicion_recorded_while_booked_is_kept_when_the_patient_waits_again() {
    let w = world().await;
    let referral = w.referral().await;
    w.s.referrals
        .waitlist(referral, Priority::Routine, &sys())
        .await
        .unwrap();
    w.slot(5).await;
    let a =
        w.s.referrals
            .book_first_available(referral, &sys())
            .await
            .unwrap()
            .appointment;
    let suspicions =
        SuspicionService::new(w.s.db.clone(), Arc::new(Profile::load("wales").unwrap()));
    let new = NewSuspicion {
        condition: "cancer".into(),
        subtype: Some("06".into()),
        subtype_scheme: None,
        unique_pathway_identifier: None,
        suspected_on: today().unwrap(),
        suspected_by: "Dr A".into(),
        recorded_by: "Nurse B".into(),
    };
    suspicions.record(referral, new, &sys()).await.unwrap();
    let raised = w.entry(referral).await;
    assert!(raised.starts_with("booked ") && raised != "booked routine");
    let reason = CancellationReason::PatientRequest;
    w.s.scheduling.cancel(a.id, reason, &sys()).await.unwrap();
    assert_eq!(w.entry(referral).await, raised.replace("booked", "waiting"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_interpreter_is_asked_for_when_the_need_is_recorded_after_booking() {
    let w = world().await;
    let request = "SELECT coalesce((SELECT concat_ws(' ', kind, language, status) FROM interpreter_requests \
                   WHERE appointment_id = $1), 'none') AS v";
    let (a, gone) = (w.book(5).await, w.book(6).await);
    let reason = CancellationReason::PatientRequest;
    w.s.scheduling
        .cancel(gone.id, reason, &sys())
        .await
        .unwrap();
    let i = InterpreterService::new(w.s.db.clone());
    let need = async |kind: Option<&str>, language: Option<&str>| {
        i.set_need(w.person, kind, language, "Reception", &sys())
            .await
            .unwrap();
    };
    assert_eq!(w.text(request, a.id).await, "none");
    need(Some("spoken"), Some("pl")).await;
    assert_eq!(w.text(request, a.id).await, "spoken pl requested");
    assert_eq!(w.text(request, gone.id).await, "none", "it was cancelled");

    // Confirmed. The same need again changes nothing; another need asks again.
    w.run(
        "UPDATE interpreter_requests SET status = 'confirmed', confirmed_by = 'Desk', confirmed_at = now() \
         WHERE appointment_id = $1",
        vec![a.id.into()],
    )
    .await;
    need(Some("spoken"), Some("pl")).await;
    assert_eq!(w.text(request, a.id).await, "spoken pl confirmed");
    need(Some("bsl"), None).await;
    assert_eq!(w.text(request, a.id).await, "bsl requested");
    need(None, None).await;
    assert_eq!(w.text(request, a.id).await, "bsl cancelled");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_video_visit_stays_one_when_moved_or_a_person_rings() {
    let w = world().await;
    w.s.virtual_visits
        .approve_service(&w.service, "Dr A", &sys())
        .await
        .unwrap();
    let a = w.book(5).await;
    w.reply(a.id, ReplyAction::Convert, Some(Modality::Video))
        .await;
    let to = w.slot(8).await;
    let (_, moved) = w.s.scheduling.rebook(a.id, to, &sys()).await.unwrap();
    assert_eq!(moved.modality, Modality::Video);
    assert!(moved.conversion_state.is_some() && moved.converted_at.is_some());
    assert!(!common::call_is_open(&w.s.db, moved.id, "in_person_again").await);

    // To a clinic where nobody has approved it: in person again, and somebody rings.
    let other = common::new_schedule_for(&w.s.db, &format!("svc-{}", Uuid::new_v4())).await;
    let to = common::free_slot(&w.s.db, other.id, 11).await.id;
    let (_, moved) = w.s.scheduling.rebook(moved.id, to, &sys()).await.unwrap();
    assert_eq!(moved.modality, Modality::InPerson);
    assert!(common::call_is_open(&w.s.db, moved.id, "in_person_again").await);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_ride_cut_off_half_way_is_finished_by_the_job() {
    let w = world().await;
    // Confirmed before staff recorded that the patient may have a ride: nothing was asked, and nothing was written.
    let a = w.book(5).await;
    w.reply(a.id, ReplyAction::Confirm, None).await;
    assert!(w.not_booked(a.id).await.is_empty(), "no ride is due");
    w.entitle().await;
    assert_eq!(w.asked(), 0);
    assert_eq!(w.not_booked(a.id).await, [NoRide::NotAsked]);
    w.settle().await;
    assert!(w.not_booked(a.id).await.is_empty());
    let first = w.s.transport.booking_for(a.id).await.unwrap().unwrap();
    assert_eq!(first.status, "booked");

    // The server stopped after the provider answered and before the answer was written.
    let cut_off = "UPDATE transport_bookings SET status = 'requested', provider_ref = NULL, window_start = NULL, \
                   window_end = NULL, updated_at = now() - interval '1 hour' WHERE id = $1";
    w.run(cut_off, vec![first.id.into()]).await;
    assert_eq!(w.not_booked(a.id).await, [NoRide::Requested]);
    let before = w.asked();
    w.settle().await;
    let again = w.s.transport.booking_for(a.id).await.unwrap().unwrap();
    assert_eq!((again.id, again.status.as_str()), (first.id, "booked"));
    let asked = w.rides.asked.lock().unwrap()[before..].to_vec();
    assert!(asked.contains(&first.id), "the same reference, so one ride");

    // The appointment was cancelled, and the server stopped before the ride was.
    w.run(
        "UPDATE appointments SET status = 'cancelled' WHERE id = $1",
        vec![a.id.into()],
    )
    .await;
    w.run(
        "UPDATE transport_bookings SET updated_at = now() - interval '1 hour' WHERE id = $1",
        vec![first.id.into()],
    )
    .await;
    w.settle().await;
    let provider_ref = format!("prov-{}", first.id);
    assert!(w.rides.cancelled.lock().unwrap().contains(&provider_ref));

    // Cancelled while the provider was being asked, and its answer was never written: a person rings.
    let b = w.book(7).await;
    w.reply(b.id, ReplyAction::Confirm, None).await;
    let lost = w.s.transport.booking_for(b.id).await.unwrap().unwrap();
    w.run(
        "UPDATE appointments SET status = 'cancelled' WHERE id = $1",
        vec![b.id.into()],
    )
    .await;
    w.run(cut_off, vec![lost.id.into()]).await;
    w.settle().await;
    w.run(
        "UPDATE transport_bookings SET updated_at = now() - interval '1 hour' WHERE id = $1",
        vec![lost.id.into()],
    )
    .await;
    w.settle().await;
    assert!(common::call_is_open(&w.s.db, b.id, "transport_failed").await);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_ride_is_only_for_a_visit_in_person() {
    let w = world().await;
    w.entitle().await;
    w.s.virtual_visits
        .approve_service(&w.service, "Dr A", &sys())
        .await
        .unwrap();
    // By phone before the patient confirms: no ride, now or from the job, and staff are not asked to arrange one.
    let a = w.book(5).await;
    w.reply(a.id, ReplyAction::Convert, Some(Modality::Phone))
        .await;
    w.reply(a.id, ReplyAction::Confirm, None).await;
    w.settle().await;
    assert!(w.s.transport.booking_for(a.id).await.unwrap().is_none());
    assert!(w.not_booked(a.id).await.is_empty());

    // By video after the ride was booked: the ride is cancelled. A clinician refuses the change: there is one again.
    let b = w.book(7).await;
    w.reply(b.id, ReplyAction::Confirm, None).await;
    let ride = w.s.transport.booking_for(b.id).await.unwrap().unwrap();
    assert_eq!(ride.status, "booked");
    w.reply(b.id, ReplyAction::Convert, Some(Modality::Video))
        .await;
    let ride = w.s.transport.booking_for(b.id).await.unwrap().unwrap();
    assert_eq!(ride.status, "cancelled");
    assert_eq!(w.rides.cancelled.lock().unwrap().len(), 1);
    w.s.virtual_visits
        .review(b.id, Review::Veto, &sys())
        .await
        .unwrap();
    assert_eq!(w.not_booked(b.id).await, [NoRide::NotAsked]);
    w.settle().await;
    let ride = w.s.transport.booking_for(b.id).await.unwrap().unwrap();
    assert_eq!(ride.status, "booked");
}

/// FND-162: the system that booked a visit could no longer move or cancel it once it was rebooked here.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_rebooked_visit_keeps_the_senders_id_the_series_the_reason_and_the_clinician() {
    use patient_administration_system::db::repositories::placer_id::{
        PlacerId, PlacerIdRepository,
    };
    let w = world().await;
    let a = w.book(5).await;
    let id = PlacerId {
        issuer: format!("EMR-{}", a.id),
        value: "V1".into(),
    };
    PlacerIdRepository::keep(&w.s.db, &id, a.id).await.unwrap();
    let clinician = Uuid::new_v4();
    w.run(
        "UPDATE appointments SET reason = 'Knee', worker_id = $2, place = 'Room 4', clinician_name = 'Dr A' WHERE id = $1",
        vec![a.id.into(), clinician.into()],
    )
    .await;
    let to = w.slot(8).await;
    let (old, moved) = w.s.scheduling.rebook(a.id, to, &sys()).await.unwrap();
    assert_eq!(old.status, AppointmentStatus::Cancelled);
    assert_eq!(
        PlacerIdRepository::find(&w.s.db, &id).await.unwrap(),
        Some(moved.id)
    );
    assert_eq!(moved.reason.as_deref(), Some("Knee"));
    assert_eq!(moved.worker_id, Some(clinician));
    // Where it is and with whom, as the other system wrote it, was said of the old time.
    assert_eq!((moved.place, moved.clinician_name), (None, None));
}
