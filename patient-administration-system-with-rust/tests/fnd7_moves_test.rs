//! FND-7, FND-16 and FND-87 (FR-265, FR-42, FR-86): an appointment moved by a message (SIU^S13) keeps its id, and
//! nothing that was settled for the old time is taken as settled for the new one.

use crate::common;
use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::{AppState, router};
use patient_administration_system::communication::MessageSender;
use patient_administration_system::communication::ladder::LadderService;
use patient_administration_system::communication::reminders::ReminderService;
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::slot::SlotRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::group_sessions::GroupSessionService;
use patient_administration_system::interpreter::InterpreterService;
use patient_administration_system::models::appointment::Appointment;
use patient_administration_system::models::communication::DeliveryChannel;
use patient_administration_system::models::schedule::{Slot, SlotStatus};
use patient_administration_system::time::days;
use patient_administration_system::transport::{
    TransportClient, TransportConfirmation, TransportRequest,
};
use patient_administration_system::upstream::StubPersonClient;
use patient_administration_system::writeback::{ReplyAction, ReplyRequest};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;
use uuid::Uuid;

type Log = Arc<Mutex<Vec<(String, String)>>>;

struct Texts(Log);

#[async_trait]
impl MessageSender for Texts {
    fn is_enabled(&self) -> bool {
        true
    }
    async fn send(
        &self,
        to: &str,
        _: &str,
        body: &str,
    ) -> patient_administration_system::Result<()> {
        self.0.lock().unwrap().push((to.into(), body.into()));
        Ok(())
    }
}

#[derive(Default)]
struct Rides(Mutex<Vec<String>>);

#[async_trait]
impl TransportClient for Rides {
    async fn book(
        &self,
        req: &TransportRequest,
    ) -> patient_administration_system::Result<TransportConfirmation> {
        Ok(TransportConfirmation {
            provider_ref: format!("ride-{}", req.reference),
            window_start: req.appointment_start - SignedDuration::from_mins(80),
            window_end: req.appointment_start - SignedDuration::from_mins(50),
        })
    }
    async fn cancel(&self, provider_ref: &str) -> patient_administration_system::Result<()> {
        self.0.lock().unwrap().push(provider_ref.into());
        Ok(())
    }
}

struct World {
    s: AppState,
    tag: String,
    phone: String,
    person: Uuid,
    schedule: Uuid,
    texts: Log,
    rides: Arc<Rides>,
}

/// A patient another system sent us, and a clinic.
async fn world() -> World {
    let texts: Log = Arc::default();
    let rides = Arc::new(Rides::default());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(StubPersonClient::new()))
        .with_sender(DeliveryChannel::Sms, Arc::new(Texts(texts.clone())))
        .with_transport_client(rides.clone());
    let schedule = common::new_schedule(&s.db).await.id;
    let mut w = World {
        s,
        tag: Uuid::new_v4().simple().to_string(),
        phone: format!("+447{:09}", Uuid::new_v4().as_u128() % 1_000_000_000),
        person: Uuid::nil(),
        schedule,
        texts,
        rides,
    };
    // A booking long past makes the patient known.
    let ack = w.siu("S12", "", "202601050900", "10").await;
    let at = ack.find("filler=").unwrap_or_else(|| panic!("{ack}")) + 7;
    let first = Uuid::parse_str(&ack[at..at + 36]).unwrap();
    w.person = w.read(first).await.person_id;
    w
}

fn minute(t: Timestamp) -> Timestamp {
    Timestamp::from_second(t.as_second() / 60 * 60).unwrap()
}

fn in_days(n: i64) -> Timestamp {
    minute(Timestamp::now() + SignedDuration::from_hours(24 * n))
}

fn mins(n: i64) -> SignedDuration {
    SignedDuration::from_mins(n)
}

impl World {
    async fn siu(&self, event: &str, filler: &str, start: &str, minutes: &str) -> String {
        let (tag, phone) = (&self.tag, &self.phone);
        let path = if event == "S12" {
            "schedule-book"
        } else {
            "schedule-reschedule"
        };
        let body = format!(
            "MSH|^~\\&|EMR-{tag}|CLINIC|PAS|HOSP|20260105||SIU^{event}|{}|P|2.5\r\
             SCH|P-{}|{filler}|||||visit||{minutes}|min|^^^{start}\r\
             PID|1||M{tag}^^^HOSP^MR||Lovelace^Ada||19900115|F|||1 Mill Lane^^Cardiff^^CF10 1AA||{phone}\r",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple(),
        );
        let r = router(self.s.clone())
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

    /// Move `appt` to `start` by message; an empty `minutes` sends no length.
    async fn move_to(&self, appt: Uuid, start: Timestamp, minutes: &str) -> String {
        let start = start.strftime("%Y%m%d%H%M%S+0000").to_string();
        self.siu("S13", &appt.to_string(), &start, minutes).await
    }

    async fn slot(&self, start: Timestamp, length: i64) -> Slot {
        SlotRepository::create(
            &self.s.db,
            &Slot::new(self.schedule, start, start + mins(length)),
        )
        .await
        .unwrap()
    }

    async fn book(&self, start: Timestamp, length: i64) -> Appointment {
        let slot = self.slot(start, length).await;
        self.s
            .scheduling
            .book_slot(slot.id, self.person, &UserContext::system())
            .await
            .unwrap()
    }

    async fn read(&self, id: Uuid) -> Appointment {
        AppointmentRepository::find_by_id(&self.s.db, id)
            .await
            .unwrap()
            .unwrap()
    }

    async fn slot_status(&self, id: Uuid) -> SlotStatus {
        SlotRepository::find_by_id(&self.s.db, id)
            .await
            .unwrap()
            .unwrap()
            .status
    }

    async fn confirm(&self, appt: Uuid) {
        let r = self
            .s
            .writeback
            .apply(
                ReplyRequest {
                    message_id: Uuid::new_v4().to_string(),
                    action: ReplyAction::Confirm,
                    appointment_id: appt,
                    person_id: self.person,
                    channel: Some("sms".into()),
                    barrier_code: None,
                    new_slot_id: None,
                    modality: None,
                    received_at: None,
                },
                &UserContext::system(),
            )
            .await
            .unwrap();
        assert!(r.reject_reason.is_none(), "{:?}", r.reject_reason);
        assert!(self.read(appt).await.confirmed_at.is_some());
    }

    /// The texts this patient has had since the last call.
    fn new_texts(&self) -> Vec<String> {
        let mut log = self.texts.lock().unwrap();
        let mine = log
            .iter()
            .filter(|(to, _)| *to == self.phone)
            .map(|(_, body)| body.clone())
            .collect();
        log.clear();
        mine
    }

    fn ladder(&self) -> LadderService {
        LadderService::new(self.s.db.clone(), self.s.communication.clone())
    }

    /// The steps that count for the time the appointment has now.
    async fn steps(&self, appt: Uuid) -> Vec<(String, String)> {
        self.s
            .db
            .all(Stmt::new(
                "SELECT step, outcome FROM reminder_steps WHERE appointment_id = $1 AND superseded_at IS NULL ORDER BY planned_for",
                [appt.into()],
            ))
            .await
            .unwrap()
            .iter()
            .map(|r| (r.col("step").unwrap(), r.col("outcome").unwrap()))
            .collect()
    }
}

fn pairs(want: &[(&str, &str)]) -> Vec<(String, String)> {
    want.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_moved_patient_is_told_and_reminded_again_for_the_new_time() {
    let w = world().await;
    let (old, new) = (in_days(20), in_days(60));
    let appt = w.book(old, 30).await.id;
    let ladder = w.ladder();
    ladder.run_once(old - days(7) + mins(1)).await.unwrap();
    assert_eq!(w.new_texts().len(), 1);
    w.confirm(appt).await;

    let ack = w.move_to(appt, new, "30").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert_eq!(w.read(appt).await.confirmed_at, None);
    assert!(!ladder.has_acted(appt).await.unwrap());

    // Told at once, once, long before the first reminder is due.
    ladder.run_once(Timestamp::now()).await.unwrap();
    let told = w.new_texts();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("has moved"), "{told:?}");
    ladder.run_once(Timestamp::now()).await.unwrap();
    assert!(w.new_texts().is_empty());

    // Then every step again.
    for before in [days(7), days(4), days(3), days(1)] {
        ladder.run_once(new - before + mins(1)).await.unwrap();
    }
    assert_eq!(w.new_texts().len(), 3);
    assert_eq!(
        w.steps(appt).await,
        pairs(&[
            ("main", "sent"),
            ("second", "sent"),
            ("call", "call_task"),
            ("final", "sent")
        ])
    );
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_move_at_short_notice_sends_one_message_and_asks_a_person_to_phone() {
    let w = world().await;
    let appt = w.book(in_days(20), 30).await.id;
    let ack = w.move_to(appt, in_days(2), "").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let ladder = w.ladder();
    ladder.run_once(Timestamp::now()).await.unwrap();
    let told = w.new_texts();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("has moved"), "{told:?}");
    assert_eq!(
        w.steps(appt).await,
        pairs(&[
            ("main", "skipped_late"),
            ("second", "skipped_late"),
            ("call", "call_task")
        ])
    );
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_single_reminder_is_sent_again_for_the_new_time() {
    let w = world().await;
    let (old, new) = (in_days(20), in_days(60));
    let appt = w.book(old, 30).await.id;
    let job = ReminderService::new(w.s.db.clone(), w.s.communication.clone());
    let lead = SignedDuration::from_hours(24);
    job.run_once(old - mins(60), lead).await.unwrap();
    assert_eq!(w.new_texts().len(), 1);
    let ack = w.move_to(appt, new, "30").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert!(
        job.run_once(Timestamp::now(), lead)
            .await
            .unwrap()
            .told_moved
            >= 1
    );
    assert!(w.new_texts()[0].contains("has moved"));
    job.run_once(new - mins(60), lead).await.unwrap();
    let again = w.new_texts();
    assert_eq!(again.len(), 1, "{again:?}");
    assert!(again[0].contains("reminder"), "{again:?}");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_move_reopens_the_interpreter_and_cancels_the_ride() {
    let w = world().await;
    let ctx = UserContext::system();
    let interpreters = InterpreterService::new(w.s.db.clone());
    interpreters
        .set_need(w.person, Some("bsl"), None, "Receptionist", &ctx)
        .await
        .unwrap();
    let t = &w.s.transport;
    t.set_eligible(w.person, "Dr A", "criteria met", &ctx)
        .await
        .unwrap();
    t.record_consent(w.person, "Nurse B", "consent", &ctx)
        .await
        .unwrap();
    let appt = w.book(in_days(20), 30).await.id;
    let request = || async {
        w.s.db
            .one(Stmt::new(
                "SELECT id, status, booking_ref FROM interpreter_requests WHERE appointment_id = $1",
                [appt.into()],
            ))
            .await
            .unwrap()
            .unwrap()
    };
    let id: Uuid = request().await.col("id").unwrap();
    interpreters
        .confirm(id, "Coordinator", Some("REF-1"), Timestamp::now(), &ctx)
        .await
        .unwrap();
    w.confirm(appt).await;
    let ride = t.booking_for(appt).await.unwrap().unwrap();
    assert_eq!(ride.status.as_str(), "booked");

    let ack = w.move_to(appt, in_days(25), "30").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let r = request().await;
    assert_eq!(r.col::<String>("status").unwrap(), "requested");
    // Kept, so that the old booking can be found and changed.
    assert_eq!(r.col::<String>("booking_ref").unwrap(), "REF-1");
    let ride = t.booking_for(appt).await.unwrap().unwrap();
    assert_eq!(ride.status.as_str(), "cancelled");
    assert_eq!(w.rides.0.lock().unwrap().len(), 1);
    // Confirming the new time books a ride for it.
    w.confirm(appt).await;
    let ride = t.booking_for(appt).await.unwrap().unwrap();
    assert_eq!(ride.status.as_str(), "booked");
    assert!(ride.window_start.unwrap() > in_days(24));
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_slot_moves_with_the_appointment_and_the_length_is_kept() {
    let w = world().await;
    let (old, new) = (in_days(20), in_days(25));
    let before = w.book(old, 45).await;
    let first = before.slot_id.unwrap();

    // Nothing in the clinic then: a slot is made, so that nobody else can have that time.
    let ack = w.move_to(before.id, new, "").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let after = w.read(before.id).await;
    assert_eq!(after.end_datetime, new + mins(45));
    let second = after.slot_id.unwrap();
    assert_ne!(second, first);
    assert_eq!(w.slot_status(first).await, SlotStatus::Free);
    assert_eq!(w.slot_status(second).await, SlotStatus::Busy);
    let ctx = UserContext::system();
    let book = |slot| w.s.scheduling.book_slot(slot, Uuid::new_v4(), &ctx);
    assert!(book(second).await.is_err());
    book(first).await.unwrap();

    // A free slot at exactly that time is taken.
    let free = w.slot(in_days(26), 45).await;
    let ack = w.move_to(before.id, free.start_datetime, "45").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert_eq!(w.read(before.id).await.slot_id, Some(free.id));
    assert_eq!(w.slot_status(free.id).await, SlotStatus::Busy);

    // A few minutes later: the same slot, moved.
    let nudged = free.start_datetime + mins(10);
    let ack = w.move_to(before.id, nudged, "45").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert_eq!(w.read(before.id).await.slot_id, Some(free.id));
    let slot = SlotRepository::find_by_id(&w.s.db, free.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (slot.start_datetime, slot.status),
        (nudged, SlotStatus::Busy)
    );
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_move_leaves_the_old_time_to_others_and_takes_none_kept_for_another_patient() {
    let w = world().await;
    let old = in_days(20);
    let before = w.book(old, 30).await;
    let first = before.slot_id.unwrap();
    // To end when it began: not the same slot moved, for nothing of the old time is used.
    let ack = w.move_to(before.id, old - mins(30), "30").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let earlier = w.read(before.id).await.slot_id.unwrap();
    assert_ne!(earlier, first);
    assert_eq!(w.slot_status(first).await, SlotStatus::Free);

    // A free slot that is being kept for somebody else, and then for this patient.
    let kept = w.slot(in_days(26), 30).await;
    let hold = Uuid::new_v4();
    let holder = |sql: &'static str, person: Uuid| {
        w.s.db
            .run(Stmt::new(sql, [hold.into(), kept.id.into(), person.into()]))
    };
    holder(
        "INSERT INTO slot_proposals (id, slot_id, person_id, status, expires_at, held_at) \
         VALUES ($1, $2, $3, 'held', now() + interval '1 hour', now())",
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    let ack = w.move_to(before.id, kept.start_datetime, "30").await;
    assert!(ack.contains("MSA|AE"), "{ack}");
    assert_eq!(w.read(before.id).await.slot_id, Some(earlier));
    assert_eq!(w.slot_status(kept.id).await, SlotStatus::Free);
    holder(
        "UPDATE slot_proposals SET person_id = $3 WHERE id = $1 AND slot_id = $2",
        w.person,
    )
    .await
    .unwrap();
    let ack = w.move_to(before.id, kept.start_datetime, "30").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert_eq!(w.read(before.id).await.slot_id, Some(kept.id));
}

/// FND-138. A fraction in SCH-11 alone still occupies the next minute.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_partial_minute_still_overlaps() {
    let w = world().await;
    let start = in_days(30);
    let at = |t: Timestamp| t.strftime("%Y%m%d%H%M%S").to_string();
    let interval = format!("{}+0000^{}.0001+0000", at(start), at(start + mins(1)));
    let ack = w.siu("S12", "", &interval, "").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    for (offset, overlaps) in [(2, false), (1, true)] {
        let stamp = format!("{}+0000", at(start + mins(offset)));
        let ack = w.siu("S12", "", &stamp, "1").await;
        assert!(ack.contains("MSA|AA"), "{ack}");
        assert_eq!(ack.contains("overlap=kept"), overlaps, "{ack}");
    }
}

/// FND-126: a sender that does not know the length may write 0.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_length_of_nothing_is_a_length_not_stated() {
    let w = world().await;
    let (old, new) = (in_days(20), in_days(25));
    let before = w.book(old, 45).await;
    let ack = w.move_to(before.id, new, "0").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let after = w.read(before.id).await;
    assert_eq!(after.end_datetime, new + mins(45));
    let slot = SlotRepository::find_by_id(&w.s.db, after.slot_id.unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(slot.end_datetime, new + mins(45));

    // With no length but an end, it lasts until then (FND-127).
    let at = |t: Timestamp| t.strftime("%Y%m%d%H%M%S+0000").to_string();
    let until = format!("{}^{}", at(new), at(new + mins(20)));
    // Our id may say whose it is (FR-280).
    let ack = w
        .siu("S13", &format!("{}^PAS", before.id), &until, "")
        .await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert_eq!(w.read(before.id).await.end_datetime, new + mins(20));

    // A new visit gets the usual 30 minutes, so a second one at the same moment is seen to overlap it.
    let start = in_days(30);
    let stamp = start.strftime("%Y%m%d%H%M%S+0000").to_string();
    let ack = w.siu("S12", "", &stamp, "0").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let ack = w.siu("S12", "", &stamp, "0").await;
    assert!(ack.contains("overlap=kept"), "{ack}");
    let ends: Vec<Timestamp> = AppointmentRepository::find_overlapping_for_patient(
        &w.s.db,
        w.person,
        start,
        start + mins(1),
    )
    .await
    .unwrap()
    .iter()
    .map(|a| a.end_datetime)
    .collect();
    assert_eq!(ends, [start + mins(30); 2]);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_move_the_clinic_cannot_take_is_refused_and_changes_nothing() {
    let w = world().await;
    let appt = w.book(in_days(20), 30).await;
    w.confirm(appt.id).await;
    let taken = w.slot(in_days(25), 30).await;
    w.s.scheduling
        .book_slot(taken.id, Uuid::new_v4(), &UserContext::system())
        .await
        .unwrap();
    let free = w.slot(in_days(26), 30).await;
    let closed = w.slot(in_days(27), 30).await;
    SlotRepository::update_status(&w.s.db, closed.id, SlotStatus::BlockedOut)
        .await
        .unwrap();
    for (start, minutes, why) in [
        (taken.start_datetime, "30", "already booked"),
        (taken.start_datetime + mins(15), "30", "already booked"),
        (closed.start_datetime, "30", "already booked or closed"),
        (free.start_datetime + mins(15), "30", "does not match"),
        // The same end as the free slot, or the same start, is not the same time.
        (free.start_datetime + mins(10), "20", "does not match"),
        (free.start_datetime, "40", "does not match"),
    ] {
        let ack = w.move_to(appt.id, start, minutes).await;
        assert!(ack.contains("MSA|AE") && ack.contains(why), "{ack}");
    }
    let after = w.read(appt.id).await;
    assert_eq!(
        (after.start_datetime, after.slot_id),
        (appt.start_datetime, appt.slot_id)
    );
    assert!(after.confirmed_at.is_some());
    assert_eq!(w.slot_status(free.id).await, SlotStatus::Free);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_new_length_alone_is_not_a_move() {
    let w = world().await;
    let start = in_days(20);
    let appt = w.book(start, 30).await.id;
    w.confirm(appt).await;
    let ack = w.move_to(appt, start, "40").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let after = w.read(appt).await;
    assert_eq!(after.end_datetime, start + mins(40));
    assert!(after.confirmed_at.is_some());
    w.ladder().run_once(Timestamp::now()).await.unwrap();
    assert!(w.new_texts().is_empty());

    // The clinic's slot has the new length too, and so it has when only the start changes.
    let times = async || {
        let slot = SlotRepository::find_by_id(&w.s.db, after.slot_id.unwrap())
            .await
            .unwrap()
            .unwrap();
        (slot.start_datetime, slot.end_datetime)
    };
    assert_eq!(times().await, (start, start + mins(40)));
    let ack = w.move_to(appt, start + mins(10), "30").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert_eq!(times().await, (start + mins(10), start + mins(40)));
}

/// Straight after its old time, or straight before it, is another time: the old one is free for somebody else.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_move_to_the_time_next_to_it_leaves_the_old_slot_free() {
    let w = world().await;
    let start = in_days(20);
    let appt = w.book(start, 30).await;
    for next in [start + mins(30), start] {
        let old = w.read(appt.id).await.slot_id.unwrap();
        let ack = w.move_to(appt.id, next, "30").await;
        assert!(ack.contains("MSA|AA"), "{ack}");
        let new = w.read(appt.id).await.slot_id.unwrap();
        assert_ne!(new, old);
        assert_eq!(w.slot_status(old).await, SlotStatus::Free);
        assert_eq!(w.slot_status(new).await, SlotStatus::Busy);
    }
}

/// A sender may repeat a visit's time. That is not a move, so a group session, whose time one patient's message must
/// not change, takes it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_same_time_again_is_taken_even_in_a_group_session() {
    let w = world().await;
    let start = in_days(20);
    let slot = w.slot(start, 30).await;
    GroupSessionService::new(w.s.db.clone())
        .set_capacity(slot.id, 3, "Clinic coordinator", &UserContext::system())
        .await
        .unwrap();
    let appt =
        w.s.scheduling
            .book_slot(slot.id, w.person, &UserContext::system())
            .await
            .unwrap();
    let ack = w.move_to(appt.id, start, "30").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert_eq!(w.read(appt.id).await.slot_id, Some(slot.id));
    let ack = w.move_to(appt.id, start + mins(10), "30").await;
    assert!(
        ack.contains("MSA|AE") && ack.contains("does not match"),
        "{ack}"
    );
}

/// Another system moves the appointment while the first message is on its way.
struct MovesMeanwhile {
    w: Arc<World>,
    to: Timestamp,
    appt: Mutex<Option<Uuid>>,
}

#[async_trait]
impl MessageSender for MovesMeanwhile {
    fn is_enabled(&self) -> bool {
        true
    }
    async fn send(&self, _: &str, _: &str, _: &str) -> patient_administration_system::Result<()> {
        let appt = self.appt.lock().unwrap().take();
        if let Some(id) = appt {
            let ack = self.w.move_to(id, self.to, "30").await;
            assert!(ack.contains("MSA|AA"), "{ack}");
        }
        Ok(())
    }
}

/// A job that read the appointment before it was moved must not use up the new date's reminders.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_move_after_the_job_read_the_appointment_keeps_every_reminder_for_the_new_time() {
    let w = world().await;
    let (old, new) = (in_days(20), in_days(60));
    let stale = w.book(old, 30).await;
    let ack = w.move_to(stale.id, new, "30").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    let ladder = w.ladder();
    // The last hours before the old time, when every step of it was due.
    let r = ladder
        .run_for(vec![stale.clone()], old - mins(20 * 60))
        .await
        .unwrap();
    assert_eq!((r.sent, r.skipped_not_booked), (0, 1), "{r:?}");
    assert_eq!(w.steps(stale.id).await, [], "nothing is settled yet");

    let moved = w.read(stale.id).await;
    for before in [days(7), days(4), days(3), days(1)] {
        ladder
            .run_for(vec![moved.clone()], new - before + mins(1))
            .await
            .unwrap();
    }
    assert_eq!(
        w.steps(stale.id).await,
        pairs(&[
            ("main", "sent"),
            ("second", "sent"),
            ("call", "call_task"),
            ("final", "sent")
        ])
    );
    assert_eq!(w.new_texts().len(), 3);
}

/// The same when the move comes while the message for the old time is being sent.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_move_while_a_reminder_is_being_sent_keeps_that_reminder_for_the_new_time() {
    let w = Arc::new(world().await);
    let (old, new) = (in_days(20), in_days(60));
    let appt = w.book(old, 30).await;
    let sender = MovesMeanwhile {
        w: w.clone(),
        to: new,
        appt: Mutex::new(Some(appt.id)),
    };
    let s =
        w.s.clone()
            .with_sender(DeliveryChannel::Sms, Arc::new(sender));
    LadderService::new(s.db.clone(), s.communication.clone())
        .run_for(vec![appt.clone()], old - days(7) + mins(1))
        .await
        .unwrap();
    let moved = w.read(appt.id).await;
    assert_eq!(moved.start_datetime, new, "it was moved during the send");
    assert_eq!(w.steps(appt.id).await, [], "the old time's step is history");

    w.ladder()
        .run_for(vec![moved], new - days(7) + mins(1))
        .await
        .unwrap();
    assert_eq!(w.steps(appt.id).await, pairs(&[("main", "sent")]));
    assert_eq!(w.new_texts().len(), 1);
}

/// FND-174: the same visit sent again, or made longer, is still when the ride was booked for.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_that_does_not_change_the_start_leaves_the_ride() {
    let w = world().await;
    let (t, ctx) = (&w.s.transport, UserContext::system());
    t.set_eligible(w.person, "Dr A", "criteria met", &ctx)
        .await
        .unwrap();
    t.record_consent(w.person, "Nurse B", "consent", &ctx)
        .await
        .unwrap();
    let start = in_days(20);
    let appt = w.book(start, 30).await.id;
    w.confirm(appt).await;
    let ride = async || t.booking_for(appt).await.unwrap().unwrap().status;
    assert_eq!(ride().await.as_str(), "booked");
    let ack = w.move_to(appt, start, "20").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert_eq!(w.read(appt).await.end_datetime, start + mins(20));
    assert_eq!(ride().await.as_str(), "booked");
    assert!(w.rides.0.lock().unwrap().is_empty());
    let ack = w.move_to(appt, start + mins(60), "20").await;
    assert!(ack.contains("MSA|AA"), "{ack}");
    assert_eq!(ride().await.as_str(), "cancelled");
}

/// FND-170: one page of people who are like the patient, and the patient not on it, is not nobody.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_patient_who_may_be_among_too_many_is_refused_and_one_who_is_found_is_not() {
    let mut w = world().await;
    let people = Arc::new(StubPersonClient::new());
    w.s = w.s.with_person_client(people.clone());
    let ack = w.siu("S12", "", "202601050900", "10").await;
    assert!(ack.contains("MSA|AA"), "somebody new: {ack}");
    for _ in 0..80 {
        let mut data = serde_json::Map::new();
        data.insert("name".into(), serde_json::json!({ "family": "Lovelace" }));
        people.insert(patient_administration_system::upstream::Person {
            id: Uuid::new_v4(),
            data,
        });
    }
    let before = people.len();
    // The number has a character that means something to the search.
    let known = w.tag.clone();
    let ack = w.siu("S12", "", "202601060900", "10").await;
    assert!(ack.contains("MSA|AA"), "somebody known: {ack}");
    w.tag = format!("{known}:9");
    let ack = w.siu("S12", "", "202601070900", "10").await;
    assert!(
        ack.contains("MSA|AE") && ack.contains("too many"),
        "somebody who may be known: {ack}"
    );
    assert_eq!(people.len(), before, "nobody was made");
}

/// FND-171: an absence locks slots by id, so a move does too, whichever of its two is the earlier.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs PostgreSQL"]
async fn a_move_by_message_waits_for_the_lower_slot_before_it_locks_the_higher() {
    use patient_administration_system::db::sql::Transact;
    let w = world().await;
    let (a, b) = (w.slot(in_days(40), 30).await, w.slot(in_days(41), 30).await);
    let (low, high) = if a.id < b.id { (a, b) } else { (b, a) };
    let ctx = UserContext::system();
    let booked = w.s.scheduling.book_slot(low.id, w.person, &ctx).await;
    let appt = booked.unwrap().id;
    let held = w.s.db.begin_txn().await.unwrap();
    let lock = |id: Uuid, how: &str| {
        Stmt::new(
            format!("SELECT id FROM slots WHERE id = $1 FOR UPDATE {how}"),
            [id.into()],
        )
    };
    held.run(lock(low.id, "")).await.unwrap();
    let looking = async {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        let free = w.s.db.run(lock(high.id, "NOWAIT")).await;
        held.commit().await.unwrap();
        assert!(free.is_ok(), "{free:?}");
    };
    let (ack, ()) = tokio::join!(w.move_to(appt, high.start_datetime, "30"), looking);
    assert!(ack.contains("MSA|AA"), "{ack}");
}
