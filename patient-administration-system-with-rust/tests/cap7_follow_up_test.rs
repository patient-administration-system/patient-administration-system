//! CAP-7: a person follows up a missed appointment on a listed service.
//! Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::waitlist::WaitlistRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::models::appointment::Appointment;
use patient_administration_system::models::waitlist::{Priority, WaitlistStatus};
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
    let service = format!("clinic-{}", Uuid::new_v4());
    let schedule = common::new_schedule_for(&s.db, &service).await.id;
    W {
        s,
        service,
        schedule,
    }
}

impl W {
    async fn book(&self, person: Uuid) -> Appointment {
        let slot = common::free_slot(&self.s.db, self.schedule, 3).await;
        self.s
            .scheduling
            .book_slot(slot.id, person, &sys())
            .await
            .unwrap()
    }
    async fn list(&self) {
        self.s
            .follow_up
            .approve_policy(&self.service, "Dr A. Clinician", &sys())
            .await
            .unwrap();
    }
    async fn tasks_for(&self, appt: Uuid) -> i64 {
        let r = self
            .s
            .db
            .one(Stmt::new(
                "SELECT count(*) AS n FROM follow_up_tasks WHERE appointment_id = $1",
                [appt.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        r.col("n").unwrap()
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_policy_without_an_approver_is_refused() {
    let w = world().await;
    for blank in ["", "  "] {
        assert!(
            w.s.follow_up
                .approve_policy(&w.service, blank, &sys())
                .await
                .is_err()
        );
    }
    assert!(
        w.s.follow_up
            .policies()
            .await
            .unwrap()
            .iter()
            .all(|p| p.service_type != w.service)
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_no_show_on_a_listed_service_creates_one_urgent_task() {
    let w = world().await;
    w.list().await;
    let a = w.book(Uuid::new_v4()).await;
    w.s.scheduling.mark_no_show(a.id, &sys()).await.unwrap();
    assert_eq!(w.tasks_for(a.id).await, 1);
    let open = common::every_page(|r| w.s.follow_up.open_tasks(r)).await;
    let t = open
        .iter()
        .find(|t| t.appointment_id == a.id)
        .expect("task is open");
    assert_eq!(t.person_id, a.person_id);
    assert_eq!(t.service_type, w.service);
    // Due within 48 hours of the miss.
    let hours = (t.due_at - jiff::Timestamp::now()).as_hours();
    assert!((46..=48).contains(&hours), "due in {hours} hours");
    assert_eq!(
        common::audit_count(&w.s.db, a.id, "follow_up_task_created").await,
        1
    );
}

/// FND-84: closing an unsuccessful follow-up must leave a phone attempt to make.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_follow_up_that_did_not_reach_the_patient_leaves_one_item_to_try_again() {
    use patient_administration_system::work_queue::{PhoneOutcome, WorkQueueService};
    let w = world().await;
    w.list().await;
    let queue = WorkQueueService::new(w.s.db.clone());
    let sync = async || queue.sync(jiff::Timestamp::now()).await.unwrap();
    for outcome in [
        "no_answer",
        "wrong_number",
        "reached_rebooked",
        "clinical_escalation",
        "declined_help",
    ] {
        let a = w.book(Uuid::new_v4()).await;
        w.s.scheduling.mark_no_show(a.id, &sys()).await.unwrap();
        let task = common::every_page(|r| w.s.follow_up.open_tasks(r))
            .await
            .into_iter()
            .find(|t| t.appointment_id == a.id)
            .unwrap();
        sync().await;
        let outstanding =
            async || {
                w.s.db.all(Stmt::new(
                "SELECT id, kind, queue, source_id, subject_kind, subject_id FROM work_items \
                 WHERE person_id = $1 AND status <> 'closed'",
                [a.person_id.into()],
            )).await.unwrap()
            };
        let first = outstanding().await;
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].col::<String>("kind").unwrap(), "follow_up");
        w.s.follow_up
            .close_task(task.id, outcome, "Sam", &sys())
            .await
            .unwrap();
        sync().await;
        sync().await;
        let open = outstanding().await;
        if !matches!(outcome, "no_answer" | "wrong_number") {
            assert!(open.is_empty(), "{outcome}");
            continue;
        }
        assert_eq!(open.len(), 1, "{outcome}");
        let row = &open[0];
        assert_eq!(row.col::<String>("kind").unwrap(), "unreached");
        assert_eq!(row.col::<String>("queue").unwrap(), "booking");
        assert_eq!(row.col::<Uuid>("source_id").unwrap(), task.id);
        assert_eq!(row.col::<String>("subject_kind").unwrap(), "appointment");
        assert_eq!(row.col::<Uuid>("subject_id").unwrap(), a.id);
        let id = row.col::<Uuid>("id").unwrap();
        queue
            .record_phone_outcome(id, PhoneOutcome::Reached, "Sam", &sys())
            .await
            .unwrap();
        sync().await;
        assert!(outstanding().await.is_empty());
        assert_eq!(
            common::audit_count(&w.s.db, a.id, "follow_up_task_closed").await,
            1
        );
        assert_eq!(common::audit_count(&w.s.db, id, "phone_outcome").await, 1);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_no_show_on_an_unlisted_service_creates_no_task() {
    let w = world().await;
    let a = w.book(Uuid::new_v4()).await;
    w.s.scheduling.mark_no_show(a.id, &sys()).await.unwrap();
    assert_eq!(w.tasks_for(a.id).await, 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn only_a_person_recording_an_outcome_closes_a_task() {
    let w = world().await;
    w.list().await;
    let a = w.book(Uuid::new_v4()).await;
    w.s.scheduling.mark_no_show(a.id, &sys()).await.unwrap();
    let id = common::every_page(|r| w.s.follow_up.open_tasks(r))
        .await
        .into_iter()
        .find(|t| t.appointment_id == a.id)
        .unwrap()
        .id;
    // Time passing, a reminder, a rebooking: none of them close it.
    assert!(
        common::every_page(|r| w.s.follow_up.open_tasks(r))
            .await
            .iter()
            .any(|t| t.id == id)
    );
    // No outcome, a made-up outcome, or no name: refused.
    assert!(
        w.s.follow_up
            .close_task(id, "", "Nurse B", &sys())
            .await
            .is_err()
    );
    assert!(
        w.s.follow_up
            .close_task(id, "discharged", "Nurse B", &sys())
            .await
            .is_err()
    );
    assert!(
        w.s.follow_up
            .close_task(id, "reached_will_attend", " ", &sys())
            .await
            .is_err()
    );
    assert!(
        common::every_page(|r| w.s.follow_up.open_tasks(r))
            .await
            .iter()
            .any(|t| t.id == id)
    );

    w.s.follow_up
        .close_task(id, "reached_will_attend", "Nurse B", &sys())
        .await
        .unwrap();
    assert!(
        common::every_page(|r| w.s.follow_up.open_tasks(r))
            .await
            .iter()
            .all(|t| t.id != id)
    );
    assert!(
        w.s.follow_up
            .close_task(id, "no_answer", "Nurse C", &sys())
            .await
            .is_err(),
        "closed once"
    );
    assert_eq!(
        common::audit_count(&w.s.db, a.id, "follow_up_task_closed").await,
        1
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_miss_never_removes_the_patient_or_touches_their_rtt_clock() {
    let w = world().await;
    w.list().await;
    let person = Uuid::new_v4();
    let entry =
        w.s.waitlist
            .add(None, person, w.service.clone(), Priority::Urgent, &sys())
            .await
            .unwrap();
    let pathway =
        w.s.rtt
            .start(person, w.service.clone(), &sys())
            .await
            .unwrap();
    let events = |db: patient_administration_system::db::sql::Pool, id: Uuid| async move {
        let r = db
            .one(Stmt::new(
                "SELECT count(*) AS n FROM rtt_clock_events WHERE pathway_id = $1",
                [id.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        r.col::<i64>("n").unwrap()
    };
    let before = events(w.s.db.clone(), pathway.id).await;

    let slot = common::free_slot(&w.s.db, w.schedule, 3).await;
    let a =
        w.s.scheduling
            .book_for_entry(entry.id, slot.id, &sys())
            .await
            .unwrap();
    w.s.scheduling.mark_no_show(a.id, &sys()).await.unwrap();

    let e = WaitlistRepository::find_entry_by_id(&w.s.db, entry.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        e.status,
        WaitlistStatus::Waiting,
        "back on the list, not removed"
    );
    assert_eq!(
        events(w.s.db.clone(), pathway.id).await,
        before,
        "the clock is untouched"
    );
    assert!(!w.s.rtt.is_breaching(pathway.id).await.unwrap());
    assert_eq!(
        w.tasks_for(a.id).await,
        1,
        "and a person is asked to make contact"
    );

    // This patient is not in the patients table, and the RTT cockpit lists every open pathway, so do not
    // leave it behind for the other suites to trip over.
    for sql in [
        "DELETE FROM rtt_clock_events WHERE pathway_id = $1",
        "DELETE FROM rtt_pathways WHERE id = $1",
    ] {
        w.s.db
            .run(Stmt::new(sql, [pathway.id.into()]))
            .await
            .unwrap();
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_http_endpoints_list_policies_and_close_tasks() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;
    let w = world().await;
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
    let uri = format!("/api/follow-up-policies/{}", w.service);
    let (st, _) = call(
        "PUT",
        uri.clone(),
        Some(serde_json::json!({ "approved_by": "" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = call(
        "PUT",
        uri,
        Some(serde_json::json!({ "approved_by": "Dr A" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let policy: patient_administration_system::follow_up::Policy =
        serde_json::from_value(v["data"].clone()).unwrap();
    assert_eq!(policy.service_type, w.service);

    let a = w.book(Uuid::new_v4()).await;
    w.s.scheduling.mark_no_show(a.id, &sys()).await.unwrap();
    let (st, v) =
        common::every_api_page(|uri| call("GET", uri, None), "/api/follow-up-tasks/open").await;
    assert_eq!(st, StatusCode::OK);
    let id = v["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["appointment_id"] == a.id.to_string())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let close = format!("/api/follow-up-tasks/{id}/outcome");
    let (st, _) = call(
        "POST",
        close.clone(),
        Some(serde_json::json!({ "outcome": "reached_rebooked", "closed_by": "" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(
        "POST",
        close.clone(),
        Some(serde_json::json!({ "outcome": "reached_rebooked", "closed_by": "Nurse B" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        "POST",
        close,
        Some(serde_json::json!({ "outcome": "no_answer", "closed_by": "Nurse B" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_patients_cancel_on_a_listed_service_is_held_for_a_person_to_phone_first() {
    use patient_administration_system::models::appointment::AppointmentStatus;
    use patient_administration_system::models::schedule::SlotStatus;
    use patient_administration_system::reply_links::{self, LinkAction};
    use patient_administration_system::writeback::{
        HELD_FOR_STAFF, ReplyAction, ReplyRequest, ReplyStatus,
    };
    let w = world().await;
    w.list().await;
    let person = Uuid::new_v4();
    let a = w.book(person).await;
    let req = ReplyRequest {
        message_id: format!("m-{}", Uuid::new_v4()),
        action: ReplyAction::Cancel,
        appointment_id: a.id,
        person_id: person,
        channel: Some("sms".into()),
        barrier_code: None,
        new_slot_id: None,
        modality: None,
        received_at: None,
    };
    let r = w.s.writeback.apply(req, &sys()).await.unwrap();
    assert_eq!(r.status, ReplyStatus::Rejected);
    assert_eq!(r.reject_reason.as_deref(), Some(HELD_FOR_STAFF));
    let now = patient_administration_system::db::repositories::appointment::AppointmentRepository::find_by_id(&w.s.db, a.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(now.status, AppointmentStatus::Booked, "not cancelled");
    let slot = patient_administration_system::db::repositories::slot::SlotRepository::find_by_id(
        &w.s.db,
        a.slot_id.unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(slot.status, SlotStatus::Busy, "the slot is not released");
    assert!(
        common::call_is_open(&w.s.db, a.id, "urgent_pathway").await,
        "a person is asked to phone"
    );

    // The same through a reply link: the second, confirmed tap is held too, and says so.
    let b = w.book(Uuid::new_v4()).await;
    let t = reply_links::mint(&w.s.db, b.id, b.person_id, b.start_datetime)
        .await
        .unwrap();
    let o =
        w.s.reply_links
            .act(&t, LinkAction::Cancel, true, &sys())
            .await
            .unwrap();
    assert_eq!(o.status, "held_for_call");
    assert!(
        o.message.contains("someone will phone you"),
        "{}",
        o.message
    );

    // A clinician's own cancel is not held.
    w.s.scheduling
        .cancel(
            a.id,
            patient_administration_system::models::appointment::CancellationReason::ProviderRequest,
            &sys(),
        )
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_cancel_on_an_unlisted_service_goes_through() {
    use patient_administration_system::writeback::{ReplyAction, ReplyRequest, ReplyStatus};
    let w = world().await;
    let person = Uuid::new_v4();
    let a = w.book(person).await;
    let req = ReplyRequest {
        message_id: format!("m-{}", Uuid::new_v4()),
        action: ReplyAction::Cancel,
        appointment_id: a.id,
        person_id: person,
        channel: Some("sms".into()),
        barrier_code: None,
        new_slot_id: None,
        modality: None,
        received_at: None,
    };
    let r = w.s.writeback.apply(req, &sys()).await.unwrap();
    assert_eq!(r.status, ReplyStatus::Applied);
}

/// FND-73: a visit in a series and a booking by HL7 have no slot to say their service.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_urgent_visit_with_no_slot_is_followed_up_and_its_cancel_is_held() {
    use patient_administration_system::models::appointment_series::{
        Frequency, RecurrenceEnd, RecurrenceRule,
    };
    use patient_administration_system::scheduling::CreateSeriesInput;
    let mut w = world().await;
    w.s = w.s.with_person_client(std::sync::Arc::new(
        patient_administration_system::upstream::StubPersonClient::new(),
    ));
    w.list().await;
    let start = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(24 * 20);
    let series = |service: String| CreateSeriesInput {
        person_id: Uuid::new_v4(),
        worker_id: None,
        service_type: service,
        start_datetime: start,
        duration_minutes: 30,
        rule: RecurrenceRule {
            frequency: Frequency::Weekly,
            interval: 1,
            by_weekday: None,
            end: RecurrenceEnd::Count { count: 2 },
        },
        reason: None,
    };
    let listed = w.s.series.create(series(w.service.clone()), &sys()).await;
    let listed = listed.unwrap().appointments;
    let unlisted = format!("routine-{}", Uuid::new_v4());
    let unlisted = w.s.series.create(series(unlisted), &sys()).await;
    let unlisted = unlisted.unwrap().appointments;
    let by_text = format!("X9^{}", w.service);
    // By message: the listed service as a code, as text only, one that is not listed, and none given.
    let mut booked = Vec::new();
    for service in [
        w.service.as_str(),
        &by_text.replace("X9", ""),
        "routine^Routine",
        "",
    ] {
        booked.push([w.by_message(service).await, w.by_message(service).await]);
    }
    let cases = [
        ("series, listed", [&listed[0], &listed[1]], true),
        ("series, not listed", [&unlisted[0], &unlisted[1]], false),
        ("message, code", [&booked[0][0], &booked[0][1]], true),
        ("message, text", [&booked[1][0], &booked[1][1]], true),
        ("message, not listed", [&booked[2][0], &booked[2][1]], false),
        ("message, not said", [&booked[3][0], &booked[3][1]], true),
    ];
    for (what, [missed, cancelled], asks_a_person) in cases {
        w.s.scheduling
            .mark_no_show(missed.id, &sys())
            .await
            .unwrap();
        assert_eq!(
            w.tasks_for(missed.id).await,
            i64::from(asks_a_person),
            "{what}"
        );
        let held = w.patient_cancels(cancelled).await;
        assert_eq!(held, asks_a_person, "{what}");
        assert_eq!(
            common::call_is_open(&w.s.db, cancelled.id, "urgent_pathway").await,
            asks_a_person,
            "{what}"
        );
    }
}

impl W {
    /// A booking by SIU^S12 for a new patient, with `service` in AIS-3.
    async fn by_message(&self, service: &str) -> Appointment {
        use axum::{
            body::{Body, to_bytes},
            http::Request,
        };
        use patient_administration_system::db::repositories::appointment::AppointmentRepository;
        use tower::ServiceExt;
        let start = (jiff::Timestamp::now() + jiff::SignedDuration::from_hours(24 * 30))
            .strftime("%Y%m%d%H%M%S+0000")
            .to_string();
        let id = Uuid::new_v4().simple();
        let body = format!(
            "MSH|^~\\&|EMR|CLINIC|PAS|HOSP|20260105||SIU^S12|{id}|P|2.5\r\
             SCH|P-{id}||||||visit||30|min|^^^{start}\r\
             PID|1||M{id}^^^HOSP^MR||Lovelace^Ada||19900115|F\r\
             RGS|1\r\
             AIS|1|A|{service}\r"
        );
        let req = Request::post("/api/hl7/v2/schedule-book")
            .header("content-type", "application/hl7-v2")
            .body(Body::from(body))
            .unwrap();
        let app = patient_administration_system::api::rest::router(self.s.clone());
        let res = app.oneshot(req).await.unwrap();
        let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        let ack = String::from_utf8(bytes.to_vec()).unwrap();
        let at = ack.find("filler=").unwrap_or_else(|| panic!("{ack}")) + 7;
        let id = Uuid::parse_str(&ack[at..at + 36]).unwrap();
        let found = AppointmentRepository::find_by_id(&self.s.db, id).await;
        found.unwrap().unwrap()
    }

    /// The patient cancels by reply. Whether it was held for a person.
    async fn patient_cancels(&self, a: &Appointment) -> bool {
        use patient_administration_system::writeback::{HELD_FOR_STAFF, ReplyAction, ReplyRequest};
        let req = ReplyRequest {
            message_id: format!("m-{}", Uuid::new_v4()),
            action: ReplyAction::Cancel,
            appointment_id: a.id,
            person_id: a.person_id,
            channel: Some("sms".into()),
            barrier_code: None,
            new_slot_id: None,
            modality: None,
            received_at: None,
        };
        let r = self.s.writeback.apply(req, &sys()).await.unwrap();
        r.reject_reason.as_deref() == Some(HELD_FOR_STAFF)
    }
}

/// FND-79: staff rang, got no answer and closed the call. The patient cancels again, and is phoned again.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_second_request_after_the_call_was_closed_is_a_new_call() {
    let w = world().await;
    w.list().await;
    let a = w.book(Uuid::new_v4()).await;
    let calls = async || {
        w.s.db
            .all(Stmt::new(
                "SELECT id, handled_at IS NULL AS open FROM staff_call_tasks WHERE appointment_id = $1 AND reason = 'urgent_pathway' ORDER BY created_at",
                [a.id.into()],
            ))
            .await
            .unwrap()
            .iter()
            .map(|r| (r.col::<Uuid>("id").unwrap(), r.col::<bool>("open").unwrap()))
            .collect::<Vec<_>>()
    };
    assert!(w.patient_cancels(&a).await);
    assert!(w.patient_cancels(&a).await);
    let first = calls().await;
    assert_eq!(first.len(), 1, "one waiting call is enough");
    let done =
        w.s.ladder
            .complete_call(first[0].0, "no_answer", &UserContext::system())
            .await;
    assert!(done.unwrap());
    assert!(w.patient_cancels(&a).await);
    let now = calls().await;
    assert_eq!(now.iter().map(|c| c.1).collect::<Vec<_>>(), [false, true]);
}
