//! OEMR-3 (FR-239): a person's disclosure log. Each outbound path (an outbox event, a subscriber, a message by
//! carrier, a postal print batch, a transport booking) shows its send with its recipients and time, no content, and
//! nobody else's. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    routing::post,
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::router;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::outbox::OutboxRepository;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use patient_administration_system::streaming::{EventPublisher, WebhookEventPublisher, dispatcher};
use patient_administration_system::subscriptions::SubscriptionService;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

/// A receiver that takes anything, on a free local port. Its URL carries a path and a query, which the log must
/// not repeat.
async fn receiver() -> (String, String) {
    let app = Router::new().route("/hook", post(|| async { StatusCode::OK }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        format!("http://127.0.0.1:{port}/hook?token=do-not-log"),
        format!("http://127.0.0.1:{port}"),
    )
}

async fn disclosures(app: &Router, person: Uuid) -> (String, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::get(format!("/api/patients/{person}/disclosures"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let text =
        String::from_utf8(to_bytes(res.into_body(), 16 << 20).await.unwrap().to_vec()).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    (text, v["data"]["disclosures"].clone())
}

fn on_path<'a>(rows: &'a Value, path: &str) -> Vec<&'a Value> {
    rows.as_array()
        .unwrap()
        .iter()
        .filter(|r| r["path"] == path)
        .collect()
}

/// A letter sent to `person` by `channel`, with secret text in it.
async fn letter(db: &Pool, person: Uuid, channel: &str) -> Uuid {
    let id = Uuid::new_v4();
    db.run(Stmt::new(
        "INSERT INTO generated_letters (id, template_id, person_id, rendered_subject, rendered_body, channel, status, \
         sent_at, created_at, updated_at) VALUES ($1, $2, $3, 'Subject', 'BODY-SECRET', $4, 'sent', now(), now(), now())",
        [id.into(), Uuid::new_v4().into(), person.into(), channel.into()],
    ))
    .await
    .unwrap();
    id
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn each_outbound_path_shows_its_send_with_recipient_and_time_and_no_content() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let app = router(state);
    let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
    let before = Timestamp::now() - SignedDuration::from_secs(1);

    // An outbox event that names only my account, sent by the dispatcher to a webhook.
    let account = Uuid::new_v4();
    db.run(Stmt::new(
        "INSERT INTO accounts (id, person_id, currency, opened_at, created_at, updated_at) \
         VALUES ($1, $2, 'GBP', now(), now(), now())",
        [account.into(), me.into()],
    ))
    .await
    .unwrap();
    let (hook, hook_origin) = receiver().await;
    let publisher: Arc<dyn EventPublisher> = Arc::new(
        WebhookEventPublisher::new(hook, None, std::time::Duration::from_secs(5)).unwrap(),
    );
    // Dated before anything else in a shared database, so the dispatcher settles these first.
    let (mine, nobodys, others) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, payload) in [
        (
            mine,
            json!({"account_id": account, "secret": "PAYLOAD-SECRET"}),
        ),
        (nobodys, json!({"slot_id": Uuid::new_v4()})),
        (others, json!({"person_id": other})),
    ] {
        db.run(Stmt::new(
            "INSERT INTO outbox_events (id, event_type, payload, at) VALUES ($1, 'AccountOpened', $2, '1999-01-01T00:00:00Z')",
            [id.into(), payload.into()],
        ))
        .await
        .unwrap();
    }
    dispatcher::tick_with_limit(&db, &publisher, 5, 3)
        .await
        .unwrap();

    // An event about me sent to a subscriber.
    db.batch("UPDATE subscriptions SET status = 'off', ended_at = now() WHERE status = 'active'")
        .await
        .unwrap();
    let (sub_url, sub_origin) = receiver().await;
    let svc = SubscriptionService::new(db.clone());
    svc.create(
        "appointment",
        &sub_url,
        None,
        "Admin Okafor",
        &UserContext::system(),
    )
    .await
    .unwrap();
    OutboxRepository::publish(
        &db,
        "AppointmentBooked",
        &json!({"appointment_id": Uuid::new_v4(), "person_id": me}),
    )
    .await
    .unwrap();
    svc.tick(Timestamp::now() + SignedDuration::from_secs(5))
        .await
        .unwrap();

    // A text through a carrier, a portal letter (which leaves for no one else) and a posted letter.
    let text = letter(&db, me, "sms").await;
    db.run(Stmt::new(
        "INSERT INTO message_receipts (id, letter_id, event, carrier, receipt_id, occurred_at) \
         VALUES ($1, $2, 'delivered', 'acme-sms', $3, now())",
        [
            Uuid::new_v4().into(),
            text.into(),
            Uuid::new_v4().to_string().into(),
        ],
    ))
    .await
    .unwrap();
    letter(&db, me, "portal").await;
    let posted = letter(&db, me, "print").await;
    let batch = Uuid::new_v4();
    db.run(Stmt::new(
        "INSERT INTO print_batches (id, created_by, sent_at, sent_by) VALUES ($1, 'clerk', now(), 'clerk')",
        [batch.into()],
    ))
    .await
    .unwrap();
    db.run(Stmt::new(
        "INSERT INTO print_batch_letters (batch_id, letter_id) VALUES ($1, $2)",
        [batch.into(), posted.into()],
    ))
    .await
    .unwrap();

    // A ride asked of the provider, and one that never left (no provider).
    for (status, reference) in [("booked", Some("RIDE-1")), ("no_provider", None)] {
        db.run(Stmt::new(
            "INSERT INTO transport_bookings (id, appointment_id, person_id, status, provider_ref, asked_at) VALUES ($1, $2, $3, $4, $5, CASE WHEN $5::text IS NOT NULL THEN now() END)",
            [Uuid::new_v4().into(), Uuid::new_v4().into(), me.into(), status.into(), reference.map(String::from).into()],
        ))
        .await
        .unwrap();
    }
    // Someone else's text.
    letter(&db, other, "sms").await;

    let (body, rows) = disclosures(&app, me).await;

    let events = on_path(&rows, "event");
    assert_eq!(
        events.len(),
        1,
        "only my event, and not the one naming nobody: {rows}"
    );
    assert_eq!(
        events[0]["recipients"],
        json!([format!("webhook {hook_origin}")])
    );
    assert_eq!(events[0]["kind"], "AccountOpened");
    assert_eq!(events[0]["ref"], mine.to_string());

    let subs = on_path(&rows, "subscription");
    assert_eq!(subs.len(), 1, "{rows}");
    assert_eq!(
        subs[0]["recipients"],
        json!([format!("subscriber {sub_origin}")])
    );
    assert_eq!(subs[0]["kind"], "AppointmentBooked");

    let messages = on_path(&rows, "message");
    assert_eq!(messages.len(), 1, "the text, not the portal letter: {rows}");
    assert_eq!(messages[0]["recipients"], json!(["acme-sms"]));
    assert_eq!(messages[0]["kind"], "sms");

    let print = on_path(&rows, "print");
    assert_eq!(print.len(), 1);
    assert_eq!(print[0]["ref"], posted.to_string());
    assert_eq!(
        print[0]["recipients"],
        json!([format!("postal print batch {batch}")])
    );

    let rides = on_path(&rows, "transport");
    assert_eq!(
        rides.len(),
        1,
        "a ride never asked of a provider disclosed nothing: {rows}"
    );
    assert_eq!(rides[0]["kind"], "booked");

    for r in rows.as_array().unwrap() {
        let at: Timestamp = r["at"].as_str().unwrap().parse().unwrap();
        assert!(at >= before, "{r}");
    }
    for secret in [
        "BODY-SECRET",
        "PAYLOAD-SECRET",
        "do-not-log",
        "/hook",
        &other.to_string(),
        &others.to_string(),
    ] {
        assert!(!body.contains(secret), "{secret} appears in the log");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_person_with_nothing_sent_has_an_empty_log() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let (_, rows) = disclosures(&app, Uuid::new_v4()).await;
    assert_eq!(rows, json!([]));
}

/// FND-175 and FND-238: what left is listed though it did not arrive, and a list that was cut says so.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_bounced_message_stays_listed_and_a_cut_list_says_so() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let app = router(state);
    let me = Uuid::new_v4();
    let bounced = letter(&db, me, "sms").await;
    let never_left = letter(&db, me, "sms").await;
    for sql in [
        "UPDATE generated_letters SET status = 'failed' WHERE id = ANY($1)",
        "UPDATE generated_letters SET sent_at = NULL WHERE id = ANY($1) AND id = ($1::uuid[])[2]",
        "INSERT INTO message_receipts (id, letter_id, event, carrier, receipt_id, occurred_at) \
         SELECT gen_random_uuid(), ($1::uuid[])[1], 'bounced', 'acme-sms', gen_random_uuid()::text, now()",
    ] {
        db.run(Stmt::new(sql, [vec![bounced, never_left].into()]))
            .await
            .unwrap();
    }
    let (_, rows) = disclosures(&app, me).await;
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    assert_eq!(rows[0]["ref"], bounced.to_string());
    assert_eq!(rows[0]["bounced"], true);
    letter(&db, me, "email").await;
    let ask = async |limit: u32| {
        let uri = format!("/api/patients/{me}/disclosures?limit={limit}");
        let req = Request::get(uri).body(Body::empty()).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice::<Value>(&body).unwrap())
    };
    let (_, cut) = ask(1).await;
    assert_eq!(cut["data"]["truncated"], true, "{cut}");
    let (_, whole) = ask(2).await;
    assert_eq!(whole["data"]["truncated"], false, "{whole}");
    assert_eq!(ask(501).await.0, StatusCode::BAD_REQUEST, "NFR-23");
}
