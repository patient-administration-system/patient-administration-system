//! CAP-13: the reminder ladder and the safe reply links. Needs PostgreSQL: `cargo test -- --ignored`.
//!
//! Each test places its appointment about a year ahead and runs the ladder with a pretend clock, so the
//! steps are exercised at their real times without waiting and without touching other tests' data.

use crate::common;

use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::communication::MessageSender;
use patient_administration_system::communication::consent::{self, QuietHours};
use patient_administration_system::communication::ladder::LadderService;
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::models::appointment::{Appointment, AppointmentStatus};
use patient_administration_system::models::communication::{
    DeliveryChannel, OptOutChannel, OptOutSource,
};
use patient_administration_system::reply_links::{self, LinkAction};
use patient_administration_system::upstream::{Person, StubPersonClient};
use patient_administration_system::writeback::{ReplyAction, ReplyRequest};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;
use uuid::Uuid;

type Log = Arc<Mutex<Vec<(String, String, String)>>>; // (channel, to, body)

struct Capture(&'static str, Log);

#[async_trait]
impl MessageSender for Capture {
    fn is_enabled(&self) -> bool {
        true
    }
    async fn send(
        &self,
        to: &str,
        _s: &str,
        body: &str,
    ) -> patient_administration_system::Result<()> {
        self.1
            .lock()
            .unwrap()
            .push((self.0.to_string(), to.to_string(), body.to_string()));
        Ok(())
    }
}

struct World {
    s: AppState,
    person: Uuid,
    appt: Appointment,
    phone: String,
    email: String,
    log: Log,
}

async fn world() -> World {
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let person = Uuid::new_v4();
    let phone = format!("+44 7{:09}", Uuid::new_v4().as_u128() % 1_000_000_000).replace(' ', "");
    let email = format!("{}@example.test", Uuid::new_v4());
    let mut data = serde_json::Map::new();
    data.insert("name".into(), serde_json::json!({ "given": "Ada" }));
    data.insert("telecom".into(), serde_json::json!([{ "system": "phone", "value": phone }, { "system": "email", "value": email }]));
    let stub = Arc::new(StubPersonClient::new());
    stub.insert(Person { id: person, data });
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub)
        .with_sender(DeliveryChannel::Sms, Arc::new(Capture("sms", log.clone())))
        .with_sender(
            DeliveryChannel::WhatsApp,
            Arc::new(Capture("whatsapp", log.clone())),
        )
        .with_sender(
            DeliveryChannel::Email,
            Arc::new(Capture("email", log.clone())),
        );
    let start = Timestamp::now()
        + patient_administration_system::time::days(365)
        + SignedDuration::from_mins((Uuid::new_v4().as_u128() % 100_000) as i64);
    let mut a = Appointment::new(person, start, start + SignedDuration::from_mins(30));
    a.status = AppointmentStatus::Booked;
    let appt = AppointmentRepository::create(&s.db, &a).await.unwrap();
    // It has no slot to say its service. Not known would count as listed for a phone call before a cancel (FR-71).
    s.db.run(Stmt::new(
        "UPDATE appointments SET service_type = 'cap13-routine' WHERE id = $1",
        [appt.id.into()],
    ))
    .await
    .unwrap();
    World {
        s,
        person,
        appt,
        phone,
        email,
        log,
    }
}

impl World {
    fn ladder(&self) -> LadderService {
        LadderService::new(self.s.db.clone(), self.s.communication.clone())
            .with_link_base(Some("https://pas.test".into()))
    }
    fn at(&self, before: SignedDuration) -> Timestamp {
        self.appt.start_datetime - before + SignedDuration::from_mins(1)
    }
    fn channels(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, to, _)| *to == self.phone || *to == self.email)
            .map(|(c, _, _)| c.clone())
            .collect()
    }
    async fn steps(&self) -> Vec<(String, String)> {
        let rows = self
            .s
            .db
            .all(Stmt::new("SELECT step, outcome FROM reminder_steps WHERE appointment_id = $1 ORDER BY planned_for",
                [self.appt.id.into()],
            ))
            .await
            .unwrap();
        rows.iter()
            .map(|r| (r.col("step").unwrap(), r.col("outcome").unwrap()))
            .collect()
    }
    /// This appointment's open call tasks as (task id, reason). Asked of the table, not of `open_calls`, which
    /// shows the first 500 of every open task and so loses a new one on a database that has seen many runs.
    async fn open_calls(&self) -> Vec<(Uuid, String)> {
        let rows = self
            .s
            .db
            .all(Stmt::new("SELECT id, reason FROM staff_call_tasks WHERE appointment_id = $1 AND handled_at IS NULL",
                [self.appt.id.into()],
            ))
            .await
            .unwrap();
        rows.iter()
            .map(|r| (r.col("id").unwrap(), r.col("reason").unwrap()))
            .collect()
    }
    async fn status(&self) -> AppointmentStatus {
        AppointmentRepository::find_by_id(&self.s.db, self.appt.id)
            .await
            .unwrap()
            .unwrap()
            .status
    }
}

const D7: fn() -> SignedDuration = || patient_administration_system::time::days(7);
const D4: fn() -> SignedDuration = || patient_administration_system::time::days(4);
const D3: fn() -> SignedDuration = || patient_administration_system::time::days(3);
const H24: fn() -> SignedDuration = || SignedDuration::from_hours(24);

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_main_prompt_goes_once_at_seven_days_with_a_link_and_is_logged() {
    let w = world().await;
    let l = w.ladder();
    // Before T-7 nothing happens.
    l.run_once(w.appt.start_datetime - patient_administration_system::time::days(8))
        .await
        .unwrap();
    assert!(w.channels().is_empty() && w.steps().await.is_empty());

    let r = l.run_once(w.at(D7())).await.unwrap();
    assert!(r.sent >= 1, "{r:?}");
    assert_eq!(
        w.steps().await,
        vec![("main".to_string(), "sent".to_string())]
    );
    let body = w
        .log
        .lock()
        .unwrap()
        .iter()
        .find(|(_, to, _)| *to == w.phone)
        .map(|(_, _, b)| b.clone())
        .expect("sent to the phone");
    assert!(body.contains("Can't come?"), "{body}");
    let url = body
        .split_whitespace()
        .find(|t| t.starts_with("https://pas.test/r/"))
        .expect("a link");
    let (token, language) = url
        .trim_start_matches("https://pas.test/r/")
        .split_once('?')
        .unwrap();
    assert_eq!(token.len(), 64, "an opaque token");
    assert_eq!(
        language, "lang=en",
        "the page opens in the message's language (FND-90)"
    );
    assert!(
        !url.contains(&w.person.to_string()) && !url.contains(&w.appt.id.to_string()),
        "no personal data in the link"
    );

    // A second scan does not send it again.
    let before = w.channels().len();
    l.run_once(w.at(D7() - SignedDuration::from_hours(1)))
        .await
        .unwrap();
    assert_eq!(w.channels().len(), before);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_silent_patient_climbs_the_whole_ladder_whatever_a_score_might_say() {
    let w = world().await;
    let l = w.ladder();
    l.run_once(w.at(D7())).await.unwrap();
    assert_eq!(
        w.channels(),
        vec!["whatsapp"],
        "the main prompt, on the template's first channel"
    );

    // T-4: no reply, so the second touch goes by a different channel, text first.
    l.run_once(w.at(D4())).await.unwrap();
    assert_eq!(w.channels(), vec!["whatsapp", "sms"]);

    // T-3: still silent, so a person is asked to phone.
    l.run_once(w.at(D3())).await.unwrap();
    assert!(
        w.steps()
            .await
            .contains(&("call".to_string(), "call_task".to_string()))
    );
    let calls = w.open_calls().await;
    assert_eq!(calls.len(), 1, "on the call list: {calls:?}");
    assert_eq!(calls[0].1, "silent");
    // Scanning again does not add a second task.
    l.run_once(w.at(D3() - SignedDuration::from_hours(2)))
        .await
        .unwrap();
    assert_eq!(w.open_calls().await.len(), 1);

    // T-24h: the final nudge goes to everyone still booked.
    l.run_once(w.at(H24())).await.unwrap();
    assert_eq!(w.channels().len(), 3);
    assert_eq!(
        w.steps().await,
        vec![
            ("main".into(), "sent".into()),
            ("second".into(), "sent".into()),
            ("call".into(), "call_task".into()),
            ("final".into(), "sent".into())
        ]
    );

    // The person phones and records it; it leaves the list.
    let id: Uuid = calls[0].0;
    assert!(
        l.complete_call(
            id,
            "reached",
            &UserContext {
                user_id: Some("nurse-1".into()),
                ..UserContext::default()
            }
        )
        .await
        .unwrap()
    );
    assert!(
        !l.complete_call(id, "reached", &UserContext::system())
            .await
            .unwrap(),
        "only once"
    );
    assert!(
        l.complete_call(id, "shrugged", &UserContext::system())
            .await
            .is_err(),
        "an unknown outcome is refused"
    );
    assert!(w.open_calls().await.iter().all(|(t, _)| *t != id));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_patient_who_confirmed_is_not_chased_but_still_gets_the_final_nudge() {
    let w = world().await;
    let l = w.ladder();
    l.run_once(w.at(D7())).await.unwrap();
    w.s.writeback
        .apply(
            ReplyRequest {
                message_id: format!("c-{}", Uuid::new_v4()),
                action: ReplyAction::Confirm,
                appointment_id: w.appt.id,
                person_id: w.person,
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
    l.run_once(w.at(D4())).await.unwrap();
    assert!(
        w.steps()
            .await
            .contains(&("second".to_string(), "skipped_replied".to_string()))
    );
    l.run_once(w.at(D3())).await.unwrap();
    assert!(
        w.steps()
            .await
            .contains(&("call".to_string(), "skipped_replied".to_string())),
        "no phone call for someone who confirmed"
    );
    assert!(w.open_calls().await.is_empty());
    l.run_once(w.at(H24())).await.unwrap();
    assert_eq!(w.channels().len(), 2, "main and final only");
    assert_eq!(
        w.steps()
            .await
            .iter()
            .map(|(s, o)| format!("{s}:{o}"))
            .collect::<Vec<_>>(),
        vec![
            "main:sent",
            "second:skipped_replied",
            "call:skipped_replied",
            "final:sent"
        ]
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_late_booked_appointment_gets_only_the_latest_due_step() {
    let w = world().await;
    let l = w.ladder();
    // Booked so late that every step is already due: one message, not four.
    l.run_once(w.appt.start_datetime - SignedDuration::from_hours(2))
        .await
        .unwrap();
    assert_eq!(w.channels().len(), 1);
    assert_eq!(
        w.steps()
            .await
            .iter()
            .filter(|(_, o)| o == "skipped_late")
            .count(),
        3
    );
    assert!(
        w.steps()
            .await
            .contains(&("final".to_string(), "sent".to_string()))
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_touch_cap_stops_further_sends() {
    let w = world().await;
    let l = w.ladder().with_max_touches(1);
    l.run_once(w.at(D7())).await.unwrap();
    l.run_once(w.at(D4())).await.unwrap();
    assert!(
        w.steps()
            .await
            .contains(&("second".to_string(), "capped".to_string()))
    );
    assert_eq!(w.channels().len(), 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn opt_outs_stop_every_step_and_quiet_hours_only_hold_one() {
    let w = world().await;
    for ch in [
        OptOutChannel::Sms,
        OptOutChannel::WhatsApp,
        OptOutChannel::AppleMessages,
        OptOutChannel::Email,
    ] {
        consent::record_optout(
            &w.s.db,
            &consent::person_subject(w.person),
            ch,
            OptOutSource::Staff,
            None,
        )
        .await
        .unwrap();
    }
    let r = w.ladder().run_once(w.at(D7())).await.unwrap();
    assert!(r.skipped_opted_out >= 1);
    assert!(w.channels().is_empty());
    assert_eq!(
        w.steps().await,
        vec![("main".to_string(), "skipped_opted_out".to_string())]
    );

    // Quiet hours: the step is held, not logged, and goes when they end.
    let q = world().await;
    let now = q.at(D7());
    // Wall-clock arithmetic, because the window is wall-clock: the random start can land in the hour the clocks go
    // back, where an hour of elapsed time later reads the same as now, and the window would leave now out.
    let local = now
        .to_zoned_datetime(patient_administration_system::inbound::messages::timezone().unwrap())
        .time();
    let around = QuietHours::parse(&format!(
        "{}-{}",
        (local - SignedDuration::from_hours(1)).strftime("%H:%M"),
        (local + SignedDuration::from_hours(1)).strftime("%H:%M")
    ))
    .ok();
    let held = q
        .ladder()
        .with_quiet_hours(around)
        .run_once(now)
        .await
        .unwrap();
    assert!(held.deferred_quiet_hours >= 1, "{held:?}");
    assert!(
        q.channels().is_empty() && q.steps().await.is_empty(),
        "held: nothing sent, nothing logged"
    );
    q.ladder().run_once(now).await.unwrap();
    assert_eq!(
        q.steps().await,
        vec![("main".to_string(), "sent".to_string())]
    );
}

// ---- links ------------------------------------------------------------------------------------

async fn link(w: &World) -> String {
    reply_links::mint(&w.s.db, w.appt.id, w.person, w.appt.start_datetime)
        .await
        .unwrap()
}

fn sys() -> UserContext {
    UserContext::system()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn opening_a_link_changes_nothing_and_only_a_tap_confirms_once() {
    let w = world().await;
    let t = link(&w).await;
    // A scanner or preview opens it many times: nothing happens.
    for _ in 0..5 {
        let i = w.s.reply_links.info(&t).await.unwrap();
        assert_eq!(i.state, "open");
        assert_eq!(i.actions, vec!["confirm", "cancel", "reschedule", "help"]);
        assert!(!i.when.is_empty());
        assert_eq!(
            i.starts_at,
            Some(w.appt.start_datetime),
            "the page formats the time itself"
        );
        assert!(
            i.time_zone.contains('/'),
            "an IANA zone such as Europe/London: {}",
            i.time_zone
        );
    }
    assert_eq!(w.status().await, AppointmentStatus::Booked);
    assert!(
        AppointmentRepository::find_by_id(&w.s.db, w.appt.id)
            .await
            .unwrap()
            .unwrap()
            .confirmed_at
            .is_none()
    );
    assert!(
        !w.ladder().has_acted(w.appt.id).await.unwrap(),
        "an open is not an action"
    );

    // A deliberate tap confirms.
    let o =
        w.s.reply_links
            .act(&t, LinkAction::Confirm, false, &sys())
            .await
            .unwrap();
    assert_eq!(o.status, "confirmed");
    assert!(
        AppointmentRepository::find_by_id(&w.s.db, w.appt.id)
            .await
            .unwrap()
            .unwrap()
            .confirmed_at
            .is_some()
    );
    assert!(w.ladder().has_acted(w.appt.id).await.unwrap());
    // And only once.
    assert!(
        w.s.reply_links
            .act(&t, LinkAction::Confirm, false, &sys())
            .await
            .is_err()
    );
    assert!(
        w.s.reply_links
            .act(&t, LinkAction::Cancel, true, &sys())
            .await
            .is_err(),
        "a used link cancels nothing"
    );
    assert_eq!(w.s.reply_links.info(&t).await.unwrap().state, "used");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn cancel_asks_are_you_sure_first_and_help_does_not_use_the_link_up() {
    let w = world().await;
    let t = link(&w).await;
    let ask =
        w.s.reply_links
            .act(&t, LinkAction::Cancel, false, &sys())
            .await
            .unwrap();
    assert_eq!(ask.status, "needs_confirmation");
    assert!(ask.message.contains("Are you sure"));
    assert_eq!(
        w.status().await,
        AppointmentStatus::Booked,
        "the first tap changed nothing"
    );
    assert_eq!(
        w.s.reply_links.info(&t).await.unwrap().state,
        "open",
        "and did not use the link"
    );
    let help =
        w.s.reply_links
            .act(&t, LinkAction::Help, false, &sys())
            .await
            .unwrap();
    assert_eq!(help.status, "help");
    assert_eq!(w.s.reply_links.info(&t).await.unwrap().state, "open");
    let done =
        w.s.reply_links
            .act(&t, LinkAction::Cancel, true, &sys())
            .await
            .unwrap();
    assert_eq!(done.status, "cancelled");
    assert_eq!(w.status().await, AppointmentStatus::Cancelled);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn reschedule_asks_for_a_person_and_leaves_the_appointment_alone() {
    let w = world().await;
    let t = link(&w).await;
    let o =
        w.s.reply_links
            .act(&t, LinkAction::Reschedule, false, &sys())
            .await
            .unwrap();
    assert_eq!(o.status, "reschedule_requested");
    assert_eq!(w.status().await, AppointmentStatus::Booked);
    assert!(
        w.open_calls()
            .await
            .iter()
            .any(|(_, reason)| reason == "reschedule_request")
    );
    assert!(
        w.ladder().has_acted(w.appt.id).await.unwrap(),
        "a reschedule request is an action: no chasing"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn bad_expired_and_double_tapped_links_are_refused() {
    let w = world().await;
    // Unknown, malformed and empty tokens look alike: "not valid".
    for bad in ["", "abc", &"0".repeat(64), &"g".repeat(64), &"a".repeat(65)] {
        assert!(w.s.reply_links.info(bad).await.is_err(), "{bad:?}");
        assert!(
            w.s.reply_links
                .act(bad, LinkAction::Confirm, false, &sys())
                .await
                .is_err()
        );
    }
    // Expired.
    let old = reply_links::mint(
        &w.s.db,
        w.appt.id,
        w.person,
        Timestamp::now() - SignedDuration::from_mins(1),
    )
    .await
    .unwrap();
    assert_eq!(w.s.reply_links.info(&old).await.unwrap().state, "expired");
    assert!(
        w.s.reply_links
            .act(&old, LinkAction::Confirm, false, &sys())
            .await
            .is_err()
    );
    // Only a hash is stored: the token itself is nowhere in the database.
    let t = link(&w).await;
    let plain =
        w.s.db
            .one(Stmt::new(
                "SELECT count(*) AS n FROM reply_tokens WHERE token_hash = $1",
                [t.clone().into()],
            ))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(plain.col::<i64>("n").unwrap(), 0);
    // Two taps at the same instant act once.
    let ctx = sys();
    let (a, b) = tokio::join!(
        w.s.reply_links.act(&t, LinkAction::Confirm, false, &ctx),
        w.s.reply_links.act(&t, LinkAction::Confirm, false, &ctx)
    );
    assert_eq!(
        [a.is_ok(), b.is_ok()].iter().filter(|x| **x).count(),
        1,
        "exactly one tap wins"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_http_endpoints_read_without_acting_and_act_on_post() {
    let w = world().await;
    let t = link(&w).await;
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
    let (st, v) = call("GET", format!("/api/reply-links/{t}"), None).await;
    assert_eq!(
        (st, v["data"]["state"].as_str()),
        (StatusCode::OK, Some("open"))
    );
    // GET on an action path does not act (only POST is routed).
    let (st, _) = call("GET", format!("/api/reply-links/{t}/confirm"), None).await;
    assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(w.status().await, AppointmentStatus::Booked);
    assert_eq!(
        call("POST", format!("/api/reply-links/{t}/frobnicate"), None)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call("GET", format!("/api/reply-links/{}", "0".repeat(64)), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    let (st, v) = call(
        "POST",
        format!("/api/reply-links/{t}/cancel"),
        Some(serde_json::json!({})),
    )
    .await;
    assert_eq!(
        (st, v["data"]["status"].as_str()),
        (StatusCode::OK, Some("needs_confirmation"))
    );
    let (st, v) = call(
        "POST",
        format!("/api/reply-links/{t}/cancel"),
        Some(serde_json::json!({ "confirmed": true })),
    )
    .await;
    assert_eq!(
        (st, v["data"]["status"].as_str()),
        (StatusCode::OK, Some("cancelled"))
    );
    assert_eq!(
        call(
            "POST",
            format!("/api/reply-links/{t}/cancel"),
            Some(serde_json::json!({ "confirmed": true }))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    // The staff call list endpoints.
    let (st, v) = call("GET", "/api/staff-call-tasks/open".into(), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["data"].is_array());
    assert_eq!(
        call(
            "POST",
            format!("/api/staff-call-tasks/{}/outcome", Uuid::new_v4()),
            Some(serde_json::json!({ "outcome": "reached" }))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_reminder_records_why_it_was_sent_and_the_history_shows_it() {
    let w = world().await;
    w.ladder().run_once(w.at(D7())).await.unwrap();
    let rows =
        w.s.db
            .all(Stmt::new(
                "SELECT \"trigger\", trigger_ref FROM generated_letters WHERE appointment_id = $1",
                [w.appt.id.into()],
            ))
            .await
            .unwrap();
    assert!(!rows.is_empty());
    for r in &rows {
        assert_eq!(r.col::<String>("trigger").unwrap(), "reminder_ladder:main");
        assert_eq!(
            r.col::<Option<String>>("trigger_ref").unwrap(),
            Some(w.appt.id.to_string())
        );
    }
    // The appointment's history lists the message with its trigger and the step in the log.
    let h = w.s.history.appointment_history(w.appt.id).await.unwrap();
    assert!(h.iter().any(|e| e.kind.as_deref() == Some("message")
        && e.reason_code.as_deref() == Some("reminder_ladder:main")));
    assert!(h.iter().any(|e| e.kind.as_deref() == Some("reminder_step")
        && e.action.as_deref() == Some("reminder_step_main")));
    // And the patient's contact log says the same, without the text of the message.
    let log = w.s.history.contact_log(w.person, 50).await.unwrap();
    assert!(log.iter().any(|e| e.kind.as_deref() == Some("message")
        && e.reason_code.as_deref() == Some("reminder_ladder:main")));
    assert!(!serde_json::to_string(&log).unwrap().contains("Can't come"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_patient_who_prefers_whatsapp_and_welsh_gets_the_welsh_message_on_whatsapp_first() {
    // NOT-6: channel and language are stored once and used on every channel.
    let w = world().await;
    w.s.contact
        .put(
            w.person,
            patient_administration_system::contact::ProfileInput {
                mobile: None,
                alternate_name: None,
                alternate_relationship: None,
                alternate_phone: None,
                alternate_email: None,
                alternate_is_carer: false,
                alternate_is_emergency: false,
                preferred_channel: Some("whatsapp".into()),
                preferred_language: Some("cy-001".into()),
                accessibility_needs: vec![],
            },
            &UserContext::system(),
        )
        .await
        .unwrap();
    w.ladder().run_once(w.at(D7())).await.unwrap();
    let log = w.log.lock().unwrap().clone();
    let first = log
        .iter()
        .find(|(_, to, _)| *to == w.phone || *to == w.email)
        .expect("a message was sent");
    assert_eq!(first.0, "whatsapp", "the preferred channel goes first");
    assert!(
        first.2.contains("Helo") && first.2.contains("atgoffa"),
        "and it is the Welsh wording: {}",
        first.2
    );
}

// --- CAS-2: the barrier check ----------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_reason_given_when_cancelling_is_recorded_and_answered_with_help_that_fits() {
    use patient_administration_system::models::appointment::BarrierCode;
    let w = world().await;
    let t = link(&w).await;
    let o =
        w.s.reply_links
            .act_with(
                &t,
                LinkAction::Cancel,
                true,
                Some(BarrierCode::CannotTravel),
                &sys(),
            )
            .await
            .unwrap();
    assert_eq!(o.status, "cancelled");
    let help = o.signpost.expect("a reason is answered with help");
    assert!(
        help.contains("Cancelling will not affect your care"),
        "{help}"
    );
    assert!(
        help.to_lowercase().contains("transport"),
        "it fits the reason: {help}"
    );
    let a = AppointmentRepository::find_by_id(&w.s.db, w.appt.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        a.barrier_code,
        Some(BarrierCode::CannotTravel),
        "recorded as a coded reason"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_reason_is_never_required_and_the_welsh_patient_gets_welsh_help() {
    use patient_administration_system::models::appointment::BarrierCode;
    // No reason: the cancel works and there is no signpost.
    let w = world().await;
    let t = link(&w).await;
    let o =
        w.s.reply_links
            .act(&t, LinkAction::Cancel, true, &sys())
            .await
            .unwrap();
    assert_eq!((o.status.as_str(), o.signpost), ("cancelled", None));
    // The first, unconfirmed tap still only asks, reason or not.
    let w2 = world().await;
    let t2 = link(&w2).await;
    let asked =
        w2.s.reply_links
            .act_with(
                &t2,
                LinkAction::Cancel,
                false,
                Some(BarrierCode::Work),
                &sys(),
            )
            .await
            .unwrap();
    assert_eq!(asked.status, "needs_confirmation");
    assert_eq!(w2.status().await, AppointmentStatus::Booked);

    // A patient who prefers Welsh is answered in Welsh.
    let w3 = world().await;
    w3.s.contact
        .put(
            w3.person,
            patient_administration_system::contact::ProfileInput {
                preferred_language: Some("cy-001".into()),
                ..Default::default()
            },
            &UserContext::system(),
        )
        .await
        .unwrap();
    let t3 = link(&w3).await;
    let o3 =
        w3.s.reply_links
            .act_with(
                &t3,
                LinkAction::Cancel,
                true,
                Some(BarrierCode::Caring),
                &sys(),
            )
            .await
            .unwrap();
    assert!(
        o3.signpost
            .unwrap()
            .contains("Ni fydd canslo yn effeithio ar eich gofal")
    );
}

#[test]
fn test_every_reason_a_patient_can_pick_has_help_in_both_languages() {
    use patient_administration_system::inbound::messages::{Lang, signpost};
    use patient_administration_system::models::appointment::BarrierCode as B;
    for code in [
        B::CannotTravel,
        B::Cost,
        B::Caring,
        B::Work,
        B::Unwell,
        B::Anxiety,
        B::AccessNeed,
        B::Other,
    ] {
        let en = signpost(Lang::En, code).unwrap_or_else(|| panic!("{code:?} has no English"));
        let cy = signpost(Lang::Cy, code).unwrap_or_else(|| panic!("{code:?} has no Welsh"));
        assert!(en.contains("will not affect your care"), "{code:?}: {en}");
        assert!(
            cy.contains("Ni fydd canslo yn effeithio ar eich gofal"),
            "{code:?}: {cy}"
        );
        assert_ne!(en, cy);
    }
}

/// QUAL-2: two scans arriving together (two replicas) send each step once, because the job runner lets only
/// one of them run at a time.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn two_scans_at_once_send_each_step_once() {
    use patient_administration_system::jobs::{Outcome, run_exclusive};
    let w = world().await;
    let ladder = Arc::new(w.ladder());
    let now = w.at(D7());
    let job = format!("ladder-{}", Uuid::new_v4());
    let scan = |l: Arc<LadderService>| move || async move { l.run_once(now).await.map(|_| ()) };
    let (a, b) = tokio::join!(
        run_exclusive(&w.s.db, &job, scan(ladder.clone())),
        run_exclusive(&w.s.db, &job, scan(ladder.clone())),
    );
    assert!(a == Outcome::Ran || b == Outcome::Ran);
    assert_eq!(
        w.steps().await,
        vec![("main".to_string(), "sent".to_string())]
    );
    assert_eq!(w.channels().len(), 1, "one text, not two");
}

// ---- faults, two runs at once, bounces (FND-18, FND-20, FND-46, FND-99) ---------------------------

/// A carrier that fails, or is slow, as told.
struct Carrier {
    down: std::sync::atomic::AtomicBool,
    slow: std::time::Duration,
    sent: Log,
}

#[async_trait]
impl MessageSender for Carrier {
    fn is_enabled(&self) -> bool {
        true
    }
    async fn send(
        &self,
        to: &str,
        _s: &str,
        body: &str,
    ) -> patient_administration_system::Result<()> {
        tokio::time::sleep(self.slow).await;
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(patient_administration_system::Error::upstream("down"));
        }
        self.sent
            .lock()
            .unwrap()
            .push(("carrier".into(), to.into(), body.into()));
        Ok(())
    }
}

/// `w` with one carrier for texts, WhatsApp and email.
fn with_carrier(w: World, down: bool, slow_ms: u64) -> (World, Arc<Carrier>) {
    let carrier = Arc::new(Carrier {
        down: down.into(),
        slow: std::time::Duration::from_millis(slow_ms),
        sent: w.log.clone(),
    });
    let mut w = w;
    for channel in [
        DeliveryChannel::Sms,
        DeliveryChannel::WhatsApp,
        DeliveryChannel::Email,
    ] {
        w.s = w.s.with_sender(channel, carrier.clone());
    }
    (w, carrier)
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_step_that_failed_for_a_passing_reason_goes_on_a_later_scan() {
    use patient_administration_system::communication::CommunicationService;
    // person-service cannot be asked for one scan.
    let w = world().await;
    let unreachable = CommunicationService::new(w.s.db.clone(), w.s.publisher.clone()).with_sender(
        DeliveryChannel::Sms,
        Arc::new(Capture("sms", w.log.clone())),
    );
    let now = w.at(D7());
    let r = LadderService::new(w.s.db.clone(), Arc::new(unreachable))
        .run_once(now)
        .await
        .unwrap();
    assert!(r.kept_due >= 1, "{r:?}");
    assert!(
        w.steps().await.is_empty(),
        "nothing is logged: it is still due"
    );
    w.ladder().run_once(now).await.unwrap();
    assert_eq!(w.steps().await, [("main".to_string(), "sent".to_string())]);

    // The carrier is down for one scan, and then until the next step is due.
    for back_in_time in [true, false] {
        let (w, carrier) = with_carrier(world().await, true, 0);
        let r = w.ladder().run_once(w.at(D7())).await.unwrap();
        assert!(r.kept_due >= 1, "{r:?}");
        assert!(w.steps().await.is_empty());
        carrier
            .down
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let (later, want) = if back_in_time {
            (D7(), vec![("main", "sent")])
        } else {
            (D4(), vec![("main", "failed"), ("second", "sent")])
        };
        w.ladder().run_once(w.at(later)).await.unwrap();
        let steps = w.steps().await;
        let steps: Vec<(&str, &str)> = steps
            .iter()
            .map(|(s, o)| (s.as_str(), o.as_str()))
            .collect();
        assert_eq!(steps, want);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn two_scans_without_a_lease_and_a_slow_carrier_send_each_message_once() {
    use patient_administration_system::communication::reminders::ReminderService;
    let (w, _) = with_carrier(world().await, false, 300);
    let now = w.at(D7());
    let (one, two) = (w.ladder(), w.ladder());
    let (a, b) = tokio::join!(one.run_once(now), two.run_once(now));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(w.channels().len(), 1, "{a:?} {b:?}");
    assert_eq!(w.steps().await, [("main".to_string(), "sent".to_string())]);

    // The single reminder has the same rule.
    let (w, _) = with_carrier(world().await, false, 300);
    let now = w.at(D7());
    let service = || ReminderService::new(w.s.db.clone(), w.s.communication.clone());
    let (one, two) = (service(), service());
    let lead = patient_administration_system::time::days(8);
    let (a, b) = tokio::join!(one.run_once(now, lead), two.run_once(now, lead));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(w.channels().len(), 1, "{a:?} {b:?}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_run_cut_off_after_the_send_does_not_send_again() {
    let w = world().await;
    let now = w.at(D7());
    w.ladder().run_once(now).await.unwrap();
    // As if the process had died before it logged the step.
    w.s.db
        .run(Stmt::new(
            "DELETE FROM reminder_steps WHERE appointment_id = $1",
            [w.appt.id.into()],
        ))
        .await
        .unwrap();
    w.ladder().run_once(now).await.unwrap();
    assert_eq!(w.channels().len(), 1);
    assert_eq!(w.steps().await, [("main".to_string(), "sent".to_string())]);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn after_a_bounce_the_next_channel_is_tried_and_not_the_same_one() {
    use patient_administration_system::communication::reminders::ReminderService;
    for ladder in [true, false] {
        let w = world().await;
        let now = w.at(D7());
        let run = async || {
            if ladder {
                w.ladder().run_once(now).await.unwrap();
            } else {
                ReminderService::new(w.s.db.clone(), w.s.communication.clone())
                    .run_once(now, patient_administration_system::time::days(8))
                    .await
                    .unwrap();
            }
        };
        run().await;
        run().await;
        let first = w.channels();
        assert_eq!(first.len(), 1);
        let letter: Uuid = w
            .s
            .db
            .one(Stmt::new(
                "SELECT id FROM generated_letters WHERE appointment_id = $1 AND status = 'sent'",
                [w.appt.id.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .col("id")
            .unwrap();
        w.s.receipts
            .record(
                "test",
                &format!("b-{letter}"),
                letter,
                "bounced",
                Some("no such number"),
                None,
                &sys(),
            )
            .await
            .unwrap();
        run().await;
        run().await;
        let both = w.channels();
        assert_eq!(both.len(), 2, "{both:?}");
        assert_ne!(both[0], both[1]);
        if ladder {
            assert_eq!(
                w.steps().await,
                vec![("main".to_string(), "sent".to_string()); 2],
                "the bounced one is kept as history"
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_automatic_text_is_refused_in_quiet_hours_where_every_message_passes() {
    use patient_administration_system::clock::FixedClock;
    use patient_administration_system::communication::reminders::ReminderService;
    use patient_administration_system::error::Error;
    let w = world().await;
    let template = ReminderService::new(w.s.db.clone(), w.s.communication.clone())
        .ensure_default_template()
        .await
        .unwrap()
        .id;
    let zone = patient_administration_system::inbound::messages::timezone().unwrap();
    let hours = QuietHours::parse("21:00-08:00").unwrap();
    let night = (0..24)
        .map(|h| Timestamp::now() + SignedDuration::from_hours(h))
        .find(|t| hours.contains(*t, zone.clone()))
        .unwrap();
    let c =
        w.s.communication
            .derive()
            .with_quiet_hours(Some(hours), FixedClock::at(night));
    let extra = serde_json::json!({ "appointment": { "when": "Monday" } });
    let user = sys();
    let send = async |channel, trigger| {
        c.generate_letter_for(
            template,
            w.person,
            None,
            channel,
            extra.clone(),
            trigger,
            None,
            &user,
        )
        .await
    };
    let refused = send(DeliveryChannel::Sms, "some_new_job").await;
    assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
    assert!(w.channels().is_empty());
    send(DeliveryChannel::Email, "some_new_job").await.unwrap();
    send(DeliveryChannel::Sms, "manual").await.unwrap();
    assert_eq!(w.channels(), ["email", "sms"]);
}
