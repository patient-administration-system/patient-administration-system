//! DTAC-7: a use that needs a patient's consent answers 403 without it. Needs PostgreSQL.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::Timestamp;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::consent::ConsentRepository;
use patient_administration_system::db::repositories::letter::LetterRepository;
use patient_administration_system::models::communication::{DeliveryChannel, LetterTemplate};
use patient_administration_system::models::consent::{Consent, ConsentType};
use patient_administration_system::privacy::consent::{has_consent, require_consent};
use patient_administration_system::upstream::{Person, StubPersonClient};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

async fn world() -> (
    patient_administration_system::api::rest::AppState,
    Uuid,
    Uuid,
) {
    let person = Uuid::new_v4();
    let mut data = serde_json::Map::new();
    data.insert("name".into(), serde_json::json!({ "given": "Ada" }));
    let stub = Arc::new(StubPersonClient::new());
    stub.insert(Person { id: person, data });
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub);
    let mut t = LetterTemplate::new(
        format!("c-{}", Uuid::new_v4()),
        "Hi".into(),
        "Hello.".into(),
    );
    t.channels = vec![DeliveryChannel::Print];
    let template = LetterRepository::create_template(&s.db, &t)
        .await
        .unwrap()
        .id;
    (s, person, template)
}

async fn grant(
    s: &patient_administration_system::api::rest::AppState,
    person: Uuid,
    kind: ConsentType,
) -> Consent {
    let c = Consent::new(
        person,
        kind,
        Timestamp::now()
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .date()
            - patient_administration_system::time::days(1),
    );
    ConsentRepository::create(&s.db, &c).await.unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn consent_is_required_active_unexpired_unrevoked_and_of_the_right_kind() {
    let (s, p, _) = world().await;
    assert!(
        require_consent(&s.db, p, ConsentType::Marketing)
            .await
            .is_err()
    );
    // A consent of another kind does not count.
    grant(&s, p, ConsentType::Research).await;
    assert!(!has_consent(&s.db, p, ConsentType::Marketing).await.unwrap());
    // Expired.
    let mut old = Consent::new(
        p,
        ConsentType::Marketing,
        Timestamp::now()
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .date()
            - patient_administration_system::time::days(30),
    );
    old.expiry_date = Some(
        Timestamp::now()
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .date()
            - patient_administration_system::time::days(1),
    );
    ConsentRepository::create(&s.db, &old).await.unwrap();
    assert!(!has_consent(&s.db, p, ConsentType::Marketing).await.unwrap());
    // Active.
    let c = grant(&s, p, ConsentType::Marketing).await;
    require_consent(&s.db, p, ConsentType::Marketing)
        .await
        .unwrap();
    // Revoked.
    ConsentRepository::revoke(&s.db, c.id).await.unwrap();
    let err = require_consent(&s.db, p, ConsentType::Marketing)
        .await
        .unwrap_err();
    assert!(
        matches!(err, patient_administration_system::Error::Forbidden(_)),
        "{err}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_marketing_message_is_refused_without_consent_and_a_service_message_needs_none() {
    let (s, p, template) = world().await;
    let marketing = serde_json::json!({ "purpose": "marketing" });
    let err = s
        .communication
        .generate_letter(
            template,
            p,
            None,
            DeliveryChannel::Print,
            marketing.clone(),
            &sys(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, patient_administration_system::Error::Forbidden(_)),
        "{err}"
    );
    // A service message (no purpose, or "service") is not held to it.
    s.communication
        .generate_letter(
            template,
            p,
            None,
            DeliveryChannel::Print,
            serde_json::json!({}),
            &sys(),
        )
        .await
        .unwrap();
    s.communication
        .generate_letter(
            template,
            p,
            None,
            DeliveryChannel::Print,
            serde_json::json!({ "purpose": "service" }),
            &sys(),
        )
        .await
        .unwrap();
    // With consent, the marketing message goes.
    grant(&s, p, ConsentType::Marketing).await;
    s.communication
        .generate_letter(template, p, None, DeliveryChannel::Print, marketing, &sys())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_http_endpoint_answers_403_for_marketing_without_consent() {
    let (s, p, template) = world().await;
    let app = patient_administration_system::api::rest::router(s.clone());
    let post = |extra: serde_json::Value| {
        let app = app.clone();
        async move {
            let r = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/letters/generate")
                        .header("content-type", "application/json")
                        .body(Body::from(serde_json::json!({ "template_id": template, "person_id": p, "channel": "print", "extra": extra }).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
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
    let (st, v) = post(serde_json::json!({ "purpose": "marketing" })).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "forbidden");
    let (st, _) = post(serde_json::json!({})).await;
    assert_eq!(st, StatusCode::OK);
    grant(&s, p, ConsentType::Marketing).await;
    let (st, _) = post(serde_json::json!({ "purpose": "marketing" })).await;
    assert_eq!(st, StatusCode::OK);
}

/// QUAL-40 finding 11 (FR-121): `PAS_MARKETING_POLICY` switches marketing enforcement between regimes.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn marketing_policy_variants_are_enforced_per_configuration() {
    use patient_administration_system::communication::consent::MARKETING_POLICY_ENV;
    let prev = std::env::var(MARKETING_POLICY_ENV).ok();
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: DB tests run with `--test-threads=1`.
            unsafe {
                match &self.0 {
                    Some(v) => std::env::set_var(MARKETING_POLICY_ENV, v),
                    None => std::env::remove_var(MARKETING_POLICY_ENV),
                }
            }
        }
    }
    let _restore = Restore(prev);

    let (s, p, template) = world().await;
    let marketing = serde_json::json!({ "purpose": "marketing" });

    // 1. electronic_opt_in_postal_allowed: Print succeeds without consent, Email fails.
    // SAFETY: single-threaded DB test.
    unsafe { std::env::set_var(MARKETING_POLICY_ENV, "electronic_opt_in_postal_allowed") };
    s.communication
        .generate_letter(
            template,
            p,
            None,
            DeliveryChannel::Print,
            marketing.clone(),
            &sys(),
        )
        .await
        .unwrap();
    let err = s
        .communication
        .generate_letter(
            template,
            p,
            None,
            DeliveryChannel::Email,
            marketing.clone(),
            &sys(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, patient_administration_system::Error::Forbidden(_)),
        "{err}"
    );

    // Whoever gave consent and took it back has objected, by post as well (FND-224).
    let days_ago = |n| {
        let today = Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC);
        today.date() - patient_administration_system::time::days(n)
    };
    let mut given = Consent::new(p, ConsentType::Marketing, days_ago(9));
    given.revoked_date = Some(days_ago(5));
    ConsentRepository::create(&s.db, &given).await.unwrap();
    let by_post = DeliveryChannel::Print;
    let err = s
        .communication
        .generate_letter(template, p, None, by_post, marketing.clone(), &sys())
        .await
        .unwrap_err();
    assert!(
        matches!(err, patient_administration_system::Error::Forbidden(_)),
        "{err}"
    );

    // 2. documented_time_bounded_opt_in: bare consent is refused; method + expiry_date succeeds.
    // SAFETY: single-threaded DB test.
    unsafe { std::env::set_var(MARKETING_POLICY_ENV, "documented_time_bounded_opt_in") };
    grant(&s, p, ConsentType::Marketing).await;
    let err = s
        .communication
        .generate_letter(
            template,
            p,
            None,
            DeliveryChannel::Print,
            marketing.clone(),
            &sys(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, patient_administration_system::Error::Forbidden(_)),
        "{err}"
    );
    let today = Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    let mut documented = Consent::new(
        p,
        ConsentType::Marketing,
        today - patient_administration_system::time::days(1),
    );
    documented.method = Some("written".into());
    documented.expiry_date = Some(today + patient_administration_system::time::days(30));
    ConsentRepository::create(&s.db, &documented).await.unwrap();
    s.communication
        .generate_letter(
            template,
            p,
            None,
            DeliveryChannel::Print,
            marketing.clone(),
            &sys(),
        )
        .await
        .unwrap();

    // 3. prohibited: refused even with documented consent, while service messages still go through.
    // SAFETY: single-threaded DB test.
    unsafe { std::env::set_var(MARKETING_POLICY_ENV, "prohibited") };
    let err = s
        .communication
        .generate_letter(template, p, None, DeliveryChannel::Print, marketing, &sys())
        .await
        .unwrap_err();
    assert!(
        matches!(err, patient_administration_system::Error::Forbidden(_)),
        "{err}"
    );
    s.communication
        .generate_letter(
            template,
            p,
            None,
            DeliveryChannel::Print,
            serde_json::json!({}),
            &sys(),
        )
        .await
        .unwrap();
}
