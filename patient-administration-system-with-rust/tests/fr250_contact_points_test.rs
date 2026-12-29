//! FR-250: a message never goes to a contact point the record marks old or out of its period. Needs
//! PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use async_trait::async_trait;
use patient_administration_system::communication::MessageSender;
use patient_administration_system::communication::reminders::ReminderService;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::models::communication::{DeliveryChannel, LetterStatus};
use patient_administration_system::upstream::{Person, StubPersonClient};
use serde_json::json;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

type Log = Arc<Mutex<Vec<String>>>;

struct Capture(Log);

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
        self.0.lock().unwrap().push(to.to_string());
        Ok(())
    }
}

fn number() -> String {
    format!("+447{:09}", Uuid::new_v4().as_u128() % 1_000_000_000)
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_text_goes_to_the_current_mobile_and_never_to_a_number_marked_old_or_expired() {
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let (old, expired, current) = (number(), number(), number());
    let stub = Arc::new(StubPersonClient::new());
    // The current number follows an old one, an expired one and one with an unreadable period.
    let moved = Uuid::new_v4();
    let mut data = serde_json::Map::new();
    data.insert("name".into(), json!({ "given": ["Ada"] }));
    data.insert(
        "telecom".into(),
        json!([
            { "system": "phone", "value": old, "use": "old" },
            { "system": "phone", "value": expired, "use": "mobile", "period": { "end": "2024-06-30" } },
            { "system": "phone", "value": number(), "use": "mobile", "period": "unknown" },
            { "system": "phone", "value": current, "use": "mobile" }
        ]),
    );
    stub.insert(Person { id: moved, data });
    // Only a number the record says is no longer theirs.
    let gone = Uuid::new_v4();
    let only_old = number();
    let mut data = serde_json::Map::new();
    data.insert("name".into(), json!({ "given": ["Bea"] }));
    data.insert(
        "telecom".into(),
        json!([{ "system": "phone", "value": only_old, "use": "old" }]),
    );
    stub.insert(Person { id: gone, data });

    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub)
        .with_sender(DeliveryChannel::Sms, Arc::new(Capture(log.clone())));
    patient_administration_system::communication::pause::resume(&s.db)
        .await
        .unwrap();
    let tpl = ReminderService::new(s.db.clone(), s.communication.clone())
        .ensure_default_template()
        .await
        .unwrap();
    let extra =
        json!({ "appointment": { "when": "Tue 3 Nov 09:30", "start": "2026-11-03T09:30:00Z" } });

    let sent = s
        .communication
        .generate_letter(
            tpl.id,
            moved,
            None,
            DeliveryChannel::Sms,
            extra.clone(),
            &UserContext::system(),
        )
        .await
        .unwrap();
    assert_eq!(sent.status, LetterStatus::Sent);
    let unsent = s
        .communication
        .generate_letter(
            tpl.id,
            gone,
            None,
            DeliveryChannel::Sms,
            extra,
            &UserContext::system(),
        )
        .await
        .unwrap();
    assert_ne!(
        unsent.status,
        LetterStatus::Sent,
        "nothing can have been sent"
    );

    let went_to = log.lock().unwrap().clone();
    assert_eq!(went_to, [current], "only the current mobile is texted");
    for never in [&old, &expired, &only_old] {
        assert!(!went_to.contains(never), "{never} was texted");
    }
}
