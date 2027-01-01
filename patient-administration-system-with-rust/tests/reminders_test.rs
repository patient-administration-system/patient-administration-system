//! Appointment reminders against a real Postgres. Skips silently without `DATABASE_URL`.

use crate::common;

use jiff::{SignedDuration, Timestamp};
use patient_administration_system::communication::LogMessageSender;
use patient_administration_system::communication::reminders::ReminderService;
use patient_administration_system::db::entities::generated_letter;
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::repositories::letter::LetterRepository;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::models::appointment::{Appointment, AppointmentStatus};
use patient_administration_system::models::communication::DeliveryChannel;
use patient_administration_system::upstream::{Person, StubPersonClient};
use std::sync::Arc;
use uuid::Uuid;

fn person(telecom: serde_json::Value) -> Person {
    let mut data = serde_json::Map::new();
    data.insert(
        "name".into(),
        serde_json::json!({ "given": "Ada", "family": "Lovelace" }),
    );
    data.insert("telecom".into(), telecom);
    Person {
        id: Uuid::new_v4(),
        data,
    }
}

async fn letters_for(
    db: &patient_administration_system::db::sql::Pool,
    appointment_id: Uuid,
) -> u64 {
    db.count(Stmt::new(
        "SELECT count(*) AS n FROM generated_letters WHERE appointment_id = $1",
        [appointment_id.into()],
    ))
    .await
    .unwrap()
}

async fn book(
    db: &patient_administration_system::db::sql::Pool,
    person_id: Uuid,
    in_hours: i64,
) -> Appointment {
    let start = Timestamp::now() + SignedDuration::from_hours(in_hours);
    let mut a = Appointment::new(person_id, start, start + SignedDuration::from_mins(30));
    a.status = AppointmentStatus::Booked;
    a.reason = Some("Knee review".into());
    AppointmentRepository::create(db, &a).await.unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn reminders_send_once_skip_unreachable_and_ignore_far_future() {
    let Some(url) = common::database_url() else {
        return;
    };
    let state = common::build_state(&url).await;

    let reachable = person(serde_json::json!([{ "system": "phone", "value": "+15555550100" }]));
    let unreachable = person(serde_json::json!([]));
    let stub = Arc::new(StubPersonClient::new());
    stub.insert(reachable.clone());
    stub.insert(unreachable.clone());

    let state = state.with_person_client(stub).with_sender(
        DeliveryChannel::WhatsApp,
        Arc::new(LogMessageSender {
            channel: "whatsapp",
        }),
    );
    let service = ReminderService::new(state.db.clone(), state.communication.clone());

    let soon = book(&state.db, reachable.id, 2).await;
    let no_contact = book(&state.db, unreachable.id, 3).await;
    let far = book(&state.db, reachable.id, 24 * 10).await;

    let first = service
        .run_once(Timestamp::now(), SignedDuration::from_hours(24))
        .await
        .unwrap();
    assert!(first.sent >= 1);
    assert_eq!(
        letters_for(&state.db, soon.id).await,
        1,
        "reachable patient is reminded once"
    );
    assert_eq!(
        letters_for(&state.db, no_contact.id).await,
        0,
        "no contact point, nothing sent"
    );
    assert_eq!(
        letters_for(&state.db, far.id).await,
        0,
        "outside the lead window"
    );

    // The patient has no language preference, so the English variant is the one used.
    let template = ReminderService::new(state.db.clone(), state.communication.clone())
        .ensure_default_template()
        .await
        .unwrap();
    assert!(
        LetterRepository::attempts(&state.db, soon.id, &[template.id])
            .await
            .unwrap()
            .reminded
    );

    // A second scan must not send again.
    service
        .run_once(Timestamp::now(), SignedDuration::from_hours(24))
        .await
        .unwrap();
    assert_eq!(letters_for(&state.db, soon.id).await, 1, "no double send");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn edited_template_wording_is_what_gets_sent() {
    let Some(url) = common::database_url() else {
        return;
    };
    let state = common::build_state(&url).await;
    let p = person(serde_json::json!([{ "system": "phone", "value": "+15555550101" }]));
    let stub = Arc::new(StubPersonClient::new());
    stub.insert(p.clone());
    let state = state.with_person_client(stub).with_sender(
        DeliveryChannel::WhatsApp,
        Arc::new(LogMessageSender {
            channel: "whatsapp",
        }),
    );
    let service = ReminderService::new(state.db.clone(), state.communication.clone());

    let mut t = service.ensure_default_template().await.unwrap();
    // The template is shared by every test, so put the wording back when this one is done.
    let original = t.body_tera.clone();
    t.body_tera = "EDITED for {{ patient.name.given }}".into();
    LetterRepository::update_template(&state.db, &t)
        .await
        .unwrap();

    let appt = book(&state.db, p.id, 4).await;
    service
        .run_once(Timestamp::now(), SignedDuration::from_hours(24))
        .await
        .unwrap();

    let letter = state
        .db
        .one_as::<generated_letter::Model>(Stmt::new(
            "SELECT * FROM generated_letters WHERE appointment_id = $1 LIMIT 1",
            [appt.id.into()],
        ))
        .await
        .unwrap()
        .expect("a reminder was generated");
    let (body, channel, status) = (
        letter.rendered_body.clone(),
        letter.channel.clone(),
        letter.status.clone(),
    );
    t.body_tera = original;
    LetterRepository::update_template(&state.db, &t)
        .await
        .unwrap();
    assert_eq!(body, "EDITED for Ada");
    assert_eq!(channel, "whatsapp");
    assert_eq!(status, "sent");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn portal_channel_stores_and_delivers_without_a_carrier_and_exposes_portal_url() {
    let Some(url) = common::database_url() else {
        return;
    };
    let state = common::build_state(&url).await;
    // A patient with no phone or email at all: the portal needs neither.
    let p = person(serde_json::json!([]));
    let stub = Arc::new(StubPersonClient::new());
    stub.insert(p.clone());
    let state = state
        .with_person_client(stub)
        .with_portal_base_url("https://pas.example.test/");
    assert_eq!(
        state.communication.portal_base_url(),
        Some("https://pas.example.test")
    );

    let mut t = patient_administration_system::models::communication::LetterTemplate::new(
        format!("portal-test-{}", Uuid::new_v4()),
        "New message".into(),
        "You have a new message. Sign in to read it: {{ portal_url }}".into(),
    );
    t.channels = vec![DeliveryChannel::Portal];
    let t = LetterRepository::create_template(&state.db, &t)
        .await
        .unwrap();

    let letter = state
        .communication
        .generate_letter(
            t.id,
            p.id,
            None,
            DeliveryChannel::Portal,
            serde_json::json!({}),
            &patient_administration_system::db::repositories::audit::UserContext::system(),
        )
        .await
        .unwrap();
    assert_eq!(letter.channel, DeliveryChannel::Portal);
    assert_eq!(
        letter.status,
        patient_administration_system::models::communication::LetterStatus::Sent
    );
    assert_eq!(
        letter.rendered_body,
        "You have a new message. Sign in to read it: https://pas.example.test/my/messages"
    );

    let mine = LetterRepository::list_for_person(&state.db, p.id, Some(DeliveryChannel::Portal))
        .await
        .unwrap();
    assert_eq!(mine.len(), 1);
    let none = LetterRepository::list_for_person(&state.db, p.id, Some(DeliveryChannel::Sms))
        .await
        .unwrap();
    assert!(none.is_empty(), "channel filter excludes other channels");
}

/// H-02: only a booked appointment is reminded. A cancelled, completed,
/// missed or arrived one inside the lead window gets nothing.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn only_a_booked_appointment_is_reminded() {
    let Some(url) = common::database_url() else {
        return;
    };
    let state = common::build_state(&url).await;
    let reachable = person(serde_json::json!([{ "system": "phone", "value": "+15555550101" }]));
    let stub = Arc::new(StubPersonClient::new());
    stub.insert(reachable.clone());
    let state = state.with_person_client(stub).with_sender(
        DeliveryChannel::WhatsApp,
        Arc::new(LogMessageSender {
            channel: "whatsapp",
        }),
    );
    let service = ReminderService::new(state.db.clone(), state.communication.clone());

    let booked = book(&state.db, reachable.id, 2).await;
    let mut others = Vec::new();
    for status in [
        AppointmentStatus::Cancelled,
        AppointmentStatus::Fulfilled,
        AppointmentStatus::NoShow,
        AppointmentStatus::Arrived,
        AppointmentStatus::Proposed,
    ] {
        let start = Timestamp::now() + SignedDuration::from_hours(3);
        let mut a = Appointment::new(reachable.id, start, start + SignedDuration::from_mins(30));
        a.status = status;
        a.reason = Some("Knee review".into());
        others.push((
            status,
            AppointmentRepository::create(&state.db, &a).await.unwrap(),
        ));
    }

    service
        .run_once(Timestamp::now(), SignedDuration::from_hours(24))
        .await
        .unwrap();
    assert_eq!(letters_for(&state.db, booked.id).await, 1);
    for (status, a) in others {
        assert_eq!(
            letters_for(&state.db, a.id).await,
            0,
            "{status:?} is not reminded"
        );
    }
}

/// PA-15: a template group a person deactivated stays inactive. Seeding fills only a language that never had a
/// template of the name, so restarts and every tick leave the group alone, and a set-up group is never doubled.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_deactivated_template_group_is_not_seeded_again() {
    use patient_administration_system::db::row::RowExt;
    const NAME: &str = "appointment_reminder_second";
    let state = common::build_state(&common::database_url().unwrap()).await;
    let svc = ReminderService::new(state.db.clone(), state.communication.clone());
    let count = |active_only: bool| {
        let db = state.db.clone();
        async move {
            db.one(Stmt::new(
                "SELECT count(*)::bigint AS n FROM letter_templates WHERE name = $1 AND (active OR NOT $2)",
                [NAME.into(), active_only.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .col::<i64>("n")
            .unwrap()
        }
    };

    // Set up (seeded here on a fresh database), and seeding twice adds nothing.
    let first = svc.ensure_templates_named(NAME).await.unwrap();
    let rows = count(false).await;
    let again = svc.ensure_templates_named(NAME).await.unwrap();
    assert_eq!(first.len(), again.len());
    assert_eq!(
        count(false).await,
        rows,
        "a set-up group is not seeded twice"
    );

    // A person deactivates the whole group; two ticks later it is still inactive and nothing was added.
    let deactivated: Vec<Uuid> = state
        .db
        .all(Stmt::new(
            "UPDATE letter_templates SET active = false WHERE name = $1 AND active RETURNING id",
            [NAME.into()],
        ))
        .await
        .unwrap()
        .iter()
        .map(|r| r.col("id").unwrap())
        .collect();
    let tick1 = svc.ensure_templates_named(NAME).await.map(|t| t.len());
    let tick2 = svc.ensure_templates_named(NAME).await.map(|t| t.len());
    let (active, all) = (count(true).await, count(false).await);
    // Put the group back before asserting, so other tests that send this message are not affected.
    state
        .db
        .run(Stmt::new(
            "UPDATE letter_templates SET active = true WHERE id = ANY($1)",
            [deactivated.clone().into()],
        ))
        .await
        .unwrap();

    assert!(!deactivated.is_empty(), "the group had active variants");
    assert_eq!(
        (tick1.unwrap(), tick2.unwrap()),
        (0, 0),
        "no active variant is offered"
    );
    assert_eq!(active, 0, "nothing was made active again");
    assert_eq!(all, rows, "no replacement template was created");
}

/// FND-45: each of these read the whole table for every appointment on every scan.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_questions_of_a_scan_have_an_index() {
    use patient_administration_system::db::row::RowExt;
    use patient_administration_system::db::sql::Transact;
    let state = common::build_state(&common::database_url().unwrap()).await;
    let txn = state.db.begin_txn().await.unwrap();
    // A small table is read whole whatever the index; this asks whether the index can be used.
    txn.run(Stmt::text("SET LOCAL enable_seqscan = off".to_string()))
        .await
        .unwrap();
    for (index, sql) in [
        (
            "idx_generated_letters_appointment",
            "EXPLAIN SELECT 1 FROM generated_letters WHERE appointment_id = $1 AND template_id = $1",
        ),
        (
            "idx_inbound_texts_appointment",
            "EXPLAIN SELECT 1 FROM inbound_texts WHERE appointment_id = $1",
        ),
    ] {
        let plan: Vec<String> = txn
            .all(Stmt::new(sql, [Uuid::new_v4().into()]))
            .await
            .unwrap()
            .iter()
            .map(|r| r.col("QUERY PLAN").unwrap())
            .collect();
        assert!(plan.join(" ").contains(index), "{plan:?}");
    }
}

/// FND-236: person-service did not answer. That is not a patient without a telephone.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_patient_who_could_not_be_looked_up_is_not_one_with_no_channel() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    // Nothing listens there.
    let down = patient_administration_system::upstream::HttpPersonClient::new(
        "http://127.0.0.1:1".into(),
        std::time::Duration::from_secs(2),
        None,
    )
    .unwrap();
    let state = state.with_person_client(Arc::new(down)).with_sender(
        DeliveryChannel::WhatsApp,
        Arc::new(LogMessageSender {
            channel: "whatsapp",
        }),
    );
    let appt = book(&state.db, Uuid::new_v4(), 1).await;
    let report = ReminderService::new(state.db.clone(), state.communication.clone())
        .run_once(Timestamp::now(), SignedDuration::from_hours(2))
        .await
        .unwrap();
    assert!(report.lookup_failed >= 1, "{report:?}");
    assert_eq!(report.skipped_no_channel, 0, "{report:?}");
    assert_eq!(letters_for(&state.db, appt.id).await, 0);
}
