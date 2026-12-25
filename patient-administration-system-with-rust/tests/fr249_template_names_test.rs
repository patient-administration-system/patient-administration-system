//! FR-249: a message greets a person by name whatever shape the upstream record has. Needs PostgreSQL:
//! `cargo test -- --ignored`.

use crate::common;

use patient_administration_system::communication::reminders::ReminderService;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::upstream::{Person, StubPersonClient};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_default_reminder_greets_by_name_for_every_shape_of_name() {
    let stub = Arc::new(StubPersonClient::new());
    let mut people = Vec::new();
    for (name, greeted) in [
        // The shape the upstream sends. This read `["Jane", "Q"]` in the message before.
        (json!({ "given": ["Jane", "Q"], "family": "Doe" }), "Jane"),
        (json!([{ "given": ["Siân"], "family": "Evans" }]), "Siân"),
        (json!({ "given": "Ada" }), "Ada"),
        // Recorded as Jane Marie, and goes by Marie (FR-283).
        (
            json!([
                { "use": "official", "given": ["Jane", "Marie"], "family": "Doe" },
                { "use": "usual", "given": ["Marie"], "family": "Doe" }
            ]),
            "Hello Marie,",
        ),
        (json!({ "text": "Björk" }), "Björk"),
    ] {
        let id = Uuid::new_v4();
        let mut data = serde_json::Map::new();
        data.insert("name".into(), name);
        stub.insert(Person { id, data });
        people.push((id, greeted));
    }
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub);
    let tpl = ReminderService::new(s.db.clone(), s.communication.clone())
        .ensure_default_template()
        .await
        .unwrap();
    for (id, greeted) in people {
        let (_subject, body, _) = s
            .communication
            .preview_letter(
                tpl.id,
                id,
                json!({ "appointment": { "when": "Tue 3 Nov 09:30", "start": "2026-11-03T09:30:00Z" } }),
                &UserContext::system(),
            )
            .await
            .unwrap();
        assert!(body.contains(greeted), "{greeted}: {body}");
        assert!(!body.contains('[') && !body.contains('"'), "{body}");
    }
}
