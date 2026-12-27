//! PILOT-7: STOP, opt-outs and quiet hours. Needs PostgreSQL: `cargo test -- --ignored`.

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
use patient_administration_system::communication::reminders::ReminderService;
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::inbound::InboundText;
use patient_administration_system::models::appointment::{Appointment, AppointmentStatus};
use patient_administration_system::models::communication::{
    DeliveryChannel, OptOutChannel, OptOutSource,
};
use patient_administration_system::upstream::{Person, StubPersonClient};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;
use uuid::Uuid;

type Log = Arc<Mutex<Vec<(String, String)>>>;

struct Capture(&'static str, Log);

#[async_trait]
impl MessageSender for Capture {
    fn is_enabled(&self) -> bool {
        true
    }
    async fn send(
        &self,
        to: &str,
        _subject: &str,
        _body: &str,
    ) -> patient_administration_system::Result<()> {
        self.1
            .lock()
            .unwrap()
            .push((self.0.to_string(), to.to_string()));
        Ok(())
    }
}

fn ctx() -> UserContext {
    UserContext::system()
}

fn number() -> String {
    format!("+44 7{:09}", Uuid::new_v4().as_u128() % 1_000_000_000)
}

fn e164(n: &str) -> String {
    n.replace(' ', "")
}

/// A patient whose upstream record has `phone` and an email, with a booked appointment 2 hours away.
async fn world(phone: &str, email: &str) -> (AppState, Uuid, Log) {
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let person = Uuid::new_v4();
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
    let start = Timestamp::now() + SignedDuration::from_hours(2);
    let mut a = Appointment::new(person, start, start + SignedDuration::from_mins(30));
    a.status = AppointmentStatus::Booked;
    AppointmentRepository::create(&s.db, &a).await.unwrap();
    (s, person, log)
}

fn to(log: &Log, addr: &str) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|(_, t)| t == addr)
        .map(|(c, _)| c.clone())
        .collect()
}

async fn scan(
    s: &AppState,
    quiet: Option<QuietHours>,
) -> patient_administration_system::communication::reminders::ReminderReport {
    ReminderService::new(s.db.clone(), s.communication.clone())
        .with_quiet_hours(quiet)
        .run_once(Timestamp::now(), SignedDuration::from_hours(24))
        .await
        .unwrap()
}

fn text(from: &str, body: &str) -> InboundText {
    InboundText {
        message_id: format!("m-{}", Uuid::new_v4()),
        from: from.into(),
        body: body.into(),
        carrier: None,
        channel: None,
        received_at: None,
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_patient_who_opted_out_of_the_text_channels_is_sent_the_email_only_and_then_nothing() {
    let email = format!("{}@example.test", Uuid::new_v4());
    let phone = e164(&number());
    let (s, person, log) = world(&phone, &email).await;
    for ch in [OptOutChannel::Sms, OptOutChannel::WhatsApp] {
        consent::record_optout(
            &s.db,
            &consent::person_subject(person),
            ch,
            OptOutSource::Staff,
            Some("tester"),
        )
        .await
        .unwrap();
    }
    scan(&s, None).await;
    assert!(
        to(&log, &phone).is_empty(),
        "no text to someone who opted out: {:?}",
        log.lock().unwrap()
    );
    assert_eq!(
        to(&log, &email),
        vec!["email"],
        "the channel they did not opt out of still works"
    );

    // Opt out of that too, on a fresh appointment: nothing is sent and it is counted, not failed.
    let email2 = format!("{}@example.test", Uuid::new_v4());
    let phone2 = e164(&number());
    let (s2, p2, log2) = world(&phone2, &email2).await;
    for ch in [
        OptOutChannel::Sms,
        OptOutChannel::WhatsApp,
        OptOutChannel::Email,
    ] {
        consent::record_optout(
            &s2.db,
            &consent::person_subject(p2),
            ch,
            OptOutSource::Staff,
            None,
        )
        .await
        .unwrap();
    }
    let r = scan(&s2, None).await;
    assert!(r.skipped_opted_out >= 1, "{r:?}");
    assert!(to(&log2, &phone2).is_empty() && to(&log2, &email2).is_empty());
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn nothing_can_bypass_an_opt_out_not_even_a_direct_letter() {
    let (s, person, _log) = world(
        &e164(&number()),
        &format!("{}@example.test", Uuid::new_v4()),
    )
    .await;
    let tpl = ReminderService::new(s.db.clone(), s.communication.clone())
        .ensure_default_template()
        .await
        .unwrap();
    consent::record_optout(
        &s.db,
        &consent::person_subject(person),
        OptOutChannel::Sms,
        OptOutSource::Staff,
        None,
    )
    .await
    .unwrap();
    let err = s
        .communication
        .generate_letter(
            tpl.id,
            person,
            None,
            DeliveryChannel::Sms,
            serde_json::json!({ "appointment": { "when": "Tue 3 Nov 09:30", "start": "2026-11-03T09:30:00Z" } }),
            &ctx(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("opted out"), "{err}");
    // Another channel for the same person is unaffected.
    let ok = s
        .communication
        .generate_letter(
            tpl.id,
            person,
            None,
            DeliveryChannel::Email,
            serde_json::json!({ "appointment": { "when": "Tue 3 Nov 09:30", "start": "2026-11-03T09:30:00Z" } }),
            &ctx(),
        )
        .await;
    assert!(ok.is_ok(), "{ok:?}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn texting_stop_stops_that_number_even_when_we_cannot_tell_who_it_is() {
    let phone = e164(&number());
    let email = format!("{}@example.test", Uuid::new_v4());
    let (s, _person, log) = world(&phone, &email).await;
    // No communication profile holds this number, so the sender is "unmatched" but STOP still counts.
    let o = s
        .inbound
        .handle(text(&phone, "STOP"), &ctx())
        .await
        .unwrap();
    assert_eq!(o.outcome, "stop");
    scan(&s, None).await;
    assert!(
        to(&log, &phone).is_empty(),
        "the number said STOP: {:?}",
        log.lock().unwrap()
    );
    assert_eq!(
        to(&log, &email),
        vec!["email"],
        "STOP on SMS does not silence email"
    );
}

/// FND-8: the carrier gives the number in E.164; the record holds it however it was typed.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_stop_holds_however_the_record_writes_the_number() {
    let _country = common::RestoreEnv::new("PAS_DEFAULT_COUNTRY_CODE");
    let country = |code: Option<&str>| {
        // SAFETY: this test runs in a process of its own, or alone (`--test-threads=1`).
        unsafe {
            match code {
                Some(c) => std::env::set_var("PAS_DEFAULT_COUNTRY_CODE", c),
                None => std::env::remove_var("PAS_DEFAULT_COUNTRY_CODE"),
            }
        }
    };
    for code in [Some("44"), None] {
        country(code);
        for form in ["0{} {}", "44{}{}", "+44 (0){} {}", "0044 {} {}"] {
            let n = format!("7{:09}", Uuid::new_v4().as_u128() % 1_000_000_000);
            let held = form.replacen("{}", &n[..4], 1).replacen("{}", &n[4..], 1);
            let email = format!("{}@example.test", Uuid::new_v4());
            let (s, _person, log) = world(&held, &email).await;
            s.inbound
                .handle(text(&format!("+44{n}"), "STOP"), &ctx())
                .await
                .unwrap();
            scan(&s, None).await;
            assert!(to(&log, &held).is_empty(), "{held} with {code:?}");
            assert_eq!(to(&log, &email), vec!["email"], "{held}");
            // START lifts it.
            s.inbound
                .handle(text(&format!("+44{n}"), "START"), &ctx())
                .await
                .unwrap();
            assert!(
                !consent::is_opted_out(&s.db, Uuid::new_v4(), DeliveryChannel::Sms, Some(&held))
                    .await
                    .unwrap(),
                "{held}"
            );
        }
        // Another number, and one too short to say whose it is, are not stopped.
        let s = common::build_state(&common::database_url().unwrap()).await;
        let other = format!("09{:09}", Uuid::new_v4().as_u128() % 1_000_000_000);
        for number in [other.as_str(), "12345"] {
            let hit =
                consent::is_opted_out(&s.db, Uuid::new_v4(), DeliveryChannel::Sms, Some(number));
            assert!(!hit.await.unwrap(), "{number}");
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn texting_start_after_stop_lets_messages_through_again() {
    let phone = e164(&number());
    let (s, _person, log) = world(&phone, &format!("{}@example.test", Uuid::new_v4())).await;
    s.inbound
        .handle(text(&phone, "stopio"), &ctx())
        .await
        .unwrap();
    let o = s
        .inbound
        .handle(text(&phone, "START"), &ctx())
        .await
        .unwrap();
    assert_eq!(o.outcome, "start");
    assert!(o.reply_text.unwrap().contains("again"));
    scan(&s, None).await;
    assert!(
        !to(&log, &phone).is_empty(),
        "messages flow again after START"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn stop_sent_on_any_text_channel_stops_all_text_channels_but_not_email() {
    let phone = e164(&number());
    let email = format!("{}@example.test", Uuid::new_v4());
    let (s, _person, log) = world(&phone, &email).await;
    let mut m = text(&phone, "STOP");
    m.channel = Some("whatsapp".into());
    s.inbound.handle(m, &ctx()).await.unwrap();
    scan(&s, None).await;
    assert!(
        to(&log, &phone).is_empty(),
        "neither WhatsApp nor SMS: {:?}",
        log.lock().unwrap()
    );
    assert_eq!(to(&log, &email), vec!["email"]);
    let mut bad = text(&phone, "STOP");
    bad.channel = Some("carrier-pigeon".into());
    assert!(
        s.inbound.handle(bad, &ctx()).await.is_err(),
        "an unknown channel is refused"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn quiet_hours_defer_the_reminder_without_losing_it() {
    let phone = e164(&number());
    let email = format!("{}@example.test", Uuid::new_v4());
    let (s, _person, log) = world(&phone, &email).await;
    // A window around the clinic's current time, so the test passes at any hour.
    let now = Timestamp::now();
    let local = now.to_zoned_datetime(
        patient_administration_system::inbound::messages::timezone()
            .unwrap()
            .clone(),
    );
    let around = format!(
        "{}-{}",
        (&local - SignedDuration::from_hours(1)).strftime("%H:%M"),
        (&local + SignedDuration::from_hours(1)).strftime("%H:%M")
    );
    let r = ReminderService::new(s.db.clone(), s.communication.clone())
        .with_quiet_hours(QuietHours::parse(&around).ok())
        .run_once(now, SignedDuration::from_hours(24))
        .await
        .unwrap();
    assert!(r.deferred_quiet_hours >= 1, "{r:?}");
    // Nothing on any channel: the e-mail sender is there, and must not be used in its place.
    let sent = log.lock().unwrap().clone();
    assert!(sent.is_empty(), "sent overnight: {sent:?}");

    // Morning: the same appointment is reminded now. Deferral lost nothing.
    let r = scan(&s, None).await;
    assert!(r.sent >= 1, "{r:?}");
    assert_eq!(to(&log, &phone).len(), 1, "{:?}", log.lock().unwrap());
    assert!(to(&log, &email).is_empty(), "sent twice");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn staff_can_record_list_and_lift_an_opt_out_over_the_api() {
    let (s, person, _log) = world(
        &e164(&number()),
        &format!("{}@example.test", Uuid::new_v4()),
    )
    .await;
    let app = patient_administration_system::api::rest::router(s.clone());
    let call = |method: &str, uri: String, body: Option<serde_json::Value>| {
        let app = app.clone();
        let method = method.to_string();
        async move {
            let mut b = Request::builder()
                .method(method.as_str())
                .uri(uri)
                .header("x-user-id", "nurse-1");
            let body = match body {
                Some(v) => {
                    b = b.header("content-type", "application/json");
                    Body::from(v.to_string())
                }
                None => Body::empty(),
            };
            let r = app.oneshot(b.body(body).unwrap()).await.unwrap();
            let st = r.status();
            let v: serde_json::Value =
                serde_json::from_slice(&to_bytes(r.into_body(), 1 << 20).await.unwrap())
                    .unwrap_or_default();
            (st, v)
        }
    };
    let base = format!("/api/patients/{person}/channel-optouts");
    assert_eq!(
        call(
            "POST",
            base.clone(),
            Some(serde_json::json!({ "channel": "pigeon" }))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            "POST",
            base.clone(),
            Some(serde_json::json!({ "channel": "voice" }))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST,
        "voice is reserved in storage but is not a supported message opt-out channel"
    );
    assert_eq!(
        call(
            "POST",
            base.clone(),
            Some(serde_json::json!({ "channel": "sms" }))
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, v) = call("GET", base.clone(), None).await;
    let list = v["data"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        (list[0]["channel"].as_str(), list[0]["source"].as_str()),
        (Some("sms"), Some("staff"))
    );
    assert!(
        consent::is_opted_out(&s.db, person, DeliveryChannel::Sms, None)
            .await
            .unwrap()
    );
    assert_eq!(
        call("DELETE", format!("{base}/sms"), None).await.0,
        StatusCode::OK
    );
    assert!(
        !consent::is_opted_out(&s.db, person, DeliveryChannel::Sms, None)
            .await
            .unwrap()
    );
    assert_eq!(
        call("DELETE", format!("{base}/sms"), None).await.0,
        StatusCode::NOT_FOUND,
        "nothing left to lift"
    );
    assert_eq!(
        call("DELETE", format!("{base}/pigeon"), None).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call("DELETE", format!("{base}/voice"), None).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn stop_and_start_from_a_number_one_patient_holds_follow_that_patient_too() {
    use patient_administration_system::contact::ProfileInput;
    let phone = e164(&number());
    let (s, person, _log) = world(&phone, &format!("{}@example.test", Uuid::new_v4())).await;
    s.contact
        .put(
            person,
            ProfileInput {
                mobile: Some(phone.clone()),
                ..Default::default()
            },
            &ctx(),
        )
        .await
        .unwrap();
    let opted_out = |channel| {
        let db = s.db.clone();
        let phone = phone.clone();
        async move {
            consent::is_opted_out(&db, person, channel, Some(&phone))
                .await
                .unwrap()
        }
    };
    assert!(!opted_out(DeliveryChannel::Sms).await);
    s.inbound
        .handle(text(&phone, "STOP"), &ctx())
        .await
        .unwrap();
    // The number and the patient behind it, on every text channel; email is not a text channel.
    for ch in [
        DeliveryChannel::Sms,
        DeliveryChannel::WhatsApp,
        DeliveryChannel::AppleMessages,
    ] {
        assert!(opted_out(ch).await, "{ch:?} after STOP");
    }
    assert!(
        consent::is_opted_out(&s.db, person, DeliveryChannel::Email, None)
            .await
            .is_ok()
    );
    assert!(
        !consent::is_opted_out(&s.db, person, DeliveryChannel::Email, None)
            .await
            .unwrap()
    );
    s.inbound
        .handle(text(&phone, "START"), &ctx())
        .await
        .unwrap();
    for ch in [DeliveryChannel::Sms, DeliveryChannel::WhatsApp] {
        assert!(!opted_out(ch).await, "{ch:?} after START");
    }
    // HELP changes nothing and is answered.
    let help = s
        .inbound
        .handle(text(&phone, "HELP"), &ctx())
        .await
        .unwrap();
    assert_eq!(help.outcome, "help");
    assert!(!opted_out(DeliveryChannel::Sms).await);
}

/// FND-13: whoever changes what a patient is sent is named, and the change is not kept without its audit row.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_change_to_an_opt_out_names_who_made_it_or_is_refused() {
    use patient_administration_system::db::sql::Conn;
    let s = common::build_state(&common::database_url().unwrap()).await;
    let person = Uuid::new_v4();
    let app = patient_administration_system::api::rest::router(s.clone());
    let call = |method: &str, uri: String, who: Option<&str>, body: serde_json::Value| {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(who) = who {
            b = b.header("x-user-id", who);
        }
        let app = app.clone();
        let req = b.body(Body::from(body.to_string())).unwrap();
        async move { app.oneshot(req).await.unwrap().status() }
    };
    for sql in [
        "CREATE OR REPLACE FUNCTION fnd13_fail() RETURNS trigger AS $$ BEGIN \
           IF NEW.user_id = 'fnd13-audit-fails' THEN RAISE EXCEPTION 'audit insert refused (fnd13)'; END IF; \
           RETURN NEW; END $$ LANGUAGE plpgsql",
        "DROP TRIGGER IF EXISTS fnd13 ON audit_log",
        "CREATE TRIGGER fnd13 BEFORE INSERT ON audit_log FOR EACH ROW EXECUTE FUNCTION fnd13_fail()",
    ] {
        s.db.batch(sql).await.unwrap();
    }
    let base = format!("/api/patients/{person}");
    let opt_outs = format!("{base}/channel-optouts");
    let kinds = format!("{base}/message-kind-refusals");
    let steps = [
        ("POST", opt_outs.clone(), "channel", "sms", "opt_out"),
        (
            "DELETE",
            format!("{opt_outs}/sms"),
            "",
            "",
            "opt_out_lifted",
        ),
        (
            "POST",
            kinds.clone(),
            "kind",
            "survey",
            "message_kind_refused",
        ),
        (
            "DELETE",
            format!("{kinds}/survey"),
            "",
            "",
            "message_kind_refusal_lifted",
        ),
    ];
    for (method, uri, key, value, action) in steps {
        let body = serde_json::json!({ key: value });
        for nobody in [None, Some("  ")] {
            let st = call(method, uri.clone(), nobody, body.clone()).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{method} {uri}");
        }
        let st = call(method, uri.clone(), Some("fnd13-audit-fails"), body.clone()).await;
        assert!(st.is_server_error(), "{method} {uri}: {st}");
        // Had either been kept, there would be nothing left to lift.
        assert_eq!(
            common::audit_count(&s.db, person, action).await,
            0,
            "{action}"
        );
        let st = call(method, uri.clone(), Some("nurse-1"), body.clone()).await;
        assert_eq!(st, StatusCode::OK, "{method} {uri}");
        assert_eq!(
            common::audit_count(&s.db, person, action).await,
            1,
            "{action}"
        );
    }
    s.db.batch("DROP TRIGGER IF EXISTS fnd13 ON audit_log")
        .await
        .unwrap();
}

/// The after-commit event is between initial consent and the actual carrier call.
#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn dispatch_rechecks_the_verified_destination_and_its_consent() {
    use patient_administration_system::communication::CommunicationService;
    use patient_administration_system::db::sql::{Conn, Pool, Stmt};
    use patient_administration_system::streaming::{DomainEvent, EventPublisher};
    struct Change(Pool, Uuid, String, bool);
    #[async_trait]
    impl EventPublisher for Change {
        async fn publish(&self, _: DomainEvent) -> patient_administration_system::Result<()> {
            self.0.run(Stmt::new("UPDATE patient_communication_profiles SET mobile_e164 = $2 WHERE person_id = $1",
                [self.1.into(), self.2.clone().into()])).await?;
            if self.3 {
                consent::record_optout(
                    &self.0,
                    &consent::address_subject(&self.2),
                    OptOutChannel::Sms,
                    OptOutSource::Staff,
                    None,
                )
                .await?;
            }
            Ok(())
        }
    }
    for (changed, stopped) in [(true, true), (true, false), (false, true)] {
        let first = e164(&number());
        let next = if changed {
            e164(&number())
        } else {
            first.clone()
        };
        let (s, person, log) = world(&first, "sms@example.test").await;
        let tpl = ReminderService::new(s.db.clone(), s.communication.clone())
            .ensure_default_template()
            .await
            .unwrap();
        s.db.run(Stmt::new("INSERT INTO patient_communication_profiles (person_id,mobile_e164,mobile_verified_at) VALUES ($1,$2,now())",
            [person.into(), first.into()])).await.unwrap();
        let service = CommunicationService::new(
            s.db.clone(),
            Arc::new(Change(s.db.clone(), person, next.clone(), stopped)),
        )
        .with_person_client(s.person_client.clone().unwrap())
        .with_sender(DeliveryChannel::Sms, Arc::new(Capture("sms", log.clone())));
        let result = service.generate_letter(tpl.id, person, None, DeliveryChannel::Sms,
            serde_json::json!({"appointment":{"when":"Tuesday","start":"2026-11-03T09:30:00Z"}}), &ctx()).await;
        assert!(
            log.lock().unwrap().is_empty(),
            "carrier called after consent or number changed"
        );
        assert!(matches!(
            result,
            Err(patient_administration_system::Error::Conflict(_))
        ));
        assert_eq!(
            patient_administration_system::contact::trusted_mobile(&s.db, person)
                .await
                .unwrap(),
            Some(next.clone())
        );
        assert_eq!(
            consent::is_opted_out(&s.db, person, DeliveryChannel::Sms, Some(&next))
                .await
                .unwrap(),
            stopped
        );
    }
}
