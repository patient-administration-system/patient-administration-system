//! FR-251: the built-in messages exist before any is sent. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use patient_administration_system::communication::reminders::{
    BUILT_IN_TEMPLATE_NAMES, ReminderService,
};
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};

async fn count(s: &patient_administration_system::api::rest::AppState) -> i64 {
    s.db.one(Stmt::new(
        "SELECT count(*)::bigint AS n FROM letter_templates WHERE name = ANY($1)",
        [BUILT_IN_TEMPLATE_NAMES
            .iter()
            .map(|n| (*n).to_string())
            .collect::<Vec<_>>()
            .into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .col::<i64>("n")
    .unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_built_in_message_exists_in_each_required_language_and_asking_twice_adds_nothing() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let svc = ReminderService::new(s.db.clone(), s.communication.clone());
    let first = svc.ensure_built_in_templates().await.unwrap();
    // English and Welsh are required unless the environment says otherwise, and each has built-in wording.
    let required = patient_administration_system::communication::templates::required_locales();
    for name in BUILT_IN_TEMPLATE_NAMES {
        let have = svc.ensure_templates_named(name).await.unwrap();
        for locale in &required {
            let lang = locale.split('-').next().unwrap();
            if ["en", "cy"].contains(&lang) {
                assert!(
                    have.iter().any(|t| &t.locale == locale && t.active),
                    "{name} has no active {locale} variant"
                );
            }
        }
        assert!(
            have.iter().all(|t| !t.body_tera.trim().is_empty()),
            "{name}"
        );
    }
    let rows = count(&s).await;
    let second = svc.ensure_built_in_templates().await.unwrap();
    assert_eq!(second, first, "asking again changed what is active");
    assert_eq!(count(&s).await, rows, "asking again added rows");
}
