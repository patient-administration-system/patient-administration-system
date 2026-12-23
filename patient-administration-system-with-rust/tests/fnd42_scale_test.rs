//! NFR-49 (FND-42, FND-44, FND-63): what the server does over and over does not grow with the size of the tables. Needs
//! PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{Router, body::Body, http::Request, routing::get};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::dashboard::dashboard_breaches;
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::outbox::DeadLetterRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use patient_administration_system::streaming::InMemoryEventPublisher;
use patient_administration_system::subscriptions::SubscriptionService;
use tower::ServiceExt;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use uuid::Uuid;

/// Columns that hold a row's id and that no lookup starts from, each with the reason. One that starts to be looked up
/// needs an index and leaves this list.
const NOT_LOOKED_UP: [(&str, &str); 38] = [
    (
        "absence_appointments.appointment_id",
        "always with its absence, which leads the key",
    ),
    (
        "admissions.admitting_worker_id",
        "only when two workers are merged",
    ),
    ("admissions.bed_id", "written and shown"),
    (
        "appointment_series.worker_id",
        "only when two workers are merged",
    ),
    ("appointments.from_waitlist_entry_id", "written and shown"),
    ("bed_occupancy_events.reservation_id", "written and shown"),
    (
        "bed_reservations.bed_id",
        "only the open one, which has an index",
    ),
    ("bed_reservations.encounter_id", "written and shown"),
    ("charges.appointment_id", "written and shown"),
    ("charges.encounter_id", "written and shown"),
    ("coverages.subscriber_id", "written and shown"),
    (
        "discharges.discharging_worker_id",
        "only when two workers are merged",
    ),
    ("encounters.department_id", "written and shown"),
    ("encounters.worker_id", "only when two workers are merged"),
    (
        "generated_letters.template_id",
        "always with its appointment, which has an index",
    ),
    ("inbound_replies.new_appointment_id", "written and shown"),
    ("inbound_replies.new_slot_id", "written and shown"),
    (
        "interpreter_cancellations.appointment_id",
        "written and shown",
    ),
    ("outbox_dead_letters.original_id", "written and shown"),
    ("pifu_requests.appointment_id", "written and shown"),
    ("rebook_offers.chosen_slot_id", "written and shown"),
    ("referrals.redirected_referral_id", "written and shown"),
    (
        "referrals.referring_worker_id",
        "only when two workers are merged",
    ),
    ("reminder_steps.letter_id", "written and shown"),
    ("slot_offers.appointment_id", "written and shown"),
    (
        "slot_offers.slot_id",
        "always with its release, which has an index",
    ),
    (
        "slot_offers.standby_entry_id",
        "always with its release, which has an index",
    ),
    ("slot_proposals.appointment_id", "written and shown"),
    (
        "slot_releases.refilled_by_appointment_id",
        "written and shown",
    ),
    (
        "staff_absences.owner_id",
        "absences in force have an index; the others only when two workers are merged",
    ),
    (
        "subscription_deliveries.outbox_event_id",
        "always with its subscription, which leads the key",
    ),
    ("person_merges_under_way.target_id", "read with its source"),
    ("support_flags.appointment_id", "written and shown"),
    ("transfers.from_bed_id", "written and shown"),
    ("transfers.to_bed_id", "written and shown"),
    ("validation_items.check_id", "written and shown"),
    (
        "validation_items.pathway_id",
        "only the live one, which has an index",
    ),
    ("work_items.subject_id", "written and shown"),
];

/// FND-63: every column that holds another row's id leads an index, or is listed above with the reason why not. An
/// index after a `…_kind` or `…_type` column counts; one for some of the rows does not, unless it leaves out only those
/// with no id.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_id_that_rows_are_looked_up_by_leads_an_index() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let found: BTreeSet<String> = s
        .db
        .all(Stmt::text(
            "SELECT c.relname || '.' || a.attname AS v \
             FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
             WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' AND a.attnum > 0 \
               AND NOT a.attisdropped AND a.atttypid = 'uuid'::regtype AND a.attname LIKE '%\\_id' \
               AND NOT EXISTS (SELECT 1 FROM pg_index i \
                 LEFT JOIN pg_attribute lead ON lead.attrelid = c.oid AND lead.attnum = i.indkey[0] \
                 WHERE i.indrelid = c.oid \
                   AND (i.indpred IS NULL OR pg_get_expr(i.indpred, c.oid) = '(' || a.attname || ' IS NOT NULL)') \
                   AND (i.indkey[0] = a.attnum \
                     OR (i.indnkeyatts > 1 AND i.indkey[1] = a.attnum AND lead.attname ~ '(^|_)(kind|type)$')))",
        ))
        .await
        .unwrap()
        .iter()
        .map(|r| r.col("v").unwrap())
        .collect();
    let listed: BTreeSet<String> = NOT_LOOKED_UP.iter().map(|(c, _)| c.to_string()).collect();
    let missing: Vec<_> = found.difference(&listed).collect();
    assert!(
        missing.is_empty(),
        "no index (add one, or list it with a reason): {missing:?}"
    );
    let stale: Vec<_> = listed.difference(&found).collect();
    assert!(stale.is_empty(), "indexed now, or gone: {stale:?}");
}

/// Counts the statements that sqlx sends.
struct Statements(Arc<AtomicUsize>);

impl<S: tracing::Subscriber> Layer<S> for Statements {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if event.metadata().target() == "sqlx::query" {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// `n` patients whose clock started 90 weeks ago, on a service of their own.
async fn long_waits(db: &Pool, service: &str, n: usize) {
    db.batch(&format!(
        "WITH p AS (INSERT INTO rtt_pathways (id, person_id, target_service, started_at, created_at, updated_at) \
           SELECT gen_random_uuid(), gen_random_uuid(), '{service}', now() - interval '90 weeks', now(), now() \
           FROM generate_series(1, {n}) RETURNING id, started_at) \
         INSERT INTO rtt_clock_events (id, pathway_id, kind, event_at, created_at) \
         SELECT gen_random_uuid(), id, 'started', started_at, now() FROM p"
    ))
    .await
    .unwrap();
}

/// FND-44: the breach panel sends as many statements for a long list as for a short one, and none at all while its
/// last figures are fresh.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_breach_panel_sends_the_same_statements_however_long_the_list_is() {
    // Not `db::connect`, which turns the logging of statements off.
    let db = sqlx::PgPool::connect(&common::database_url().unwrap())
        .await
        .unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::registry().with(Statements(sent.clone())),
    );
    let page = async |app: &Router| {
        let request = Request::get("/breaches").body(Body::empty()).unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await;
        String::from_utf8(body.unwrap().to_vec()).unwrap()
    };
    let service = format!("breach-{}", Uuid::new_v4());
    let mut counts = Vec::new();
    for more in [10, 90] {
        long_waits(&db, &service, more).await;
        // A state of its own each time: a new cache.
        let state = AppState::new(db.clone(), Arc::new(InMemoryEventPublisher::new()));
        let app = Router::new()
            .route("/breaches", get(dashboard_breaches))
            .with_state(state);
        let before = sent.load(Ordering::SeqCst);
        let html = page(&app).await;
        counts.push(sent.load(Ordering::SeqCst) - before);
        if more == 90 {
            assert!(html.contains("The 20 longest of"), "{html}");
        }
        let after = sent.load(Ordering::SeqCst);
        assert_eq!(page(&app).await, html);
        assert_eq!(sent.load(Ordering::SeqCst), after, "the same figures again");
    }
    // Before the last check, so that a failure leaves none either: they fill the first page of every list of long waits.
    for sql in [
        "DELETE FROM rtt_clock_events WHERE pathway_id IN (SELECT id FROM rtt_pathways WHERE target_service = $1)",
        "DELETE FROM rtt_pathways WHERE target_service = $1",
    ] {
        db.run(Stmt::new(sql, [service.clone().into()]))
            .await
            .unwrap();
    }
    assert_eq!(counts, [2, 2]);
}

/// The outbox event ids queued for a subscription.
async fn queued(db: &Pool, subscription: Uuid) -> BTreeSet<Uuid> {
    db.all(Stmt::new(
        "SELECT outbox_event_id FROM subscription_deliveries WHERE subscription_id = $1",
        [subscription.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|r| r.col("outbox_event_id").unwrap())
    .collect()
}

/// An outbox event stamped `minutes` ago and already sent by the global publisher.
async fn event(db: &Pool, minutes: i64) -> Uuid {
    let id = Uuid::new_v4();
    db.run(Stmt::new(
        "INSERT INTO outbox_events (id, event_type, payload, published, at) VALUES ($1, 'AppointmentBooked', $2, true, $3)",
        [
            id.into(),
            serde_json::json!({"appointment_id": Uuid::new_v4()}).into(),
            (Timestamp::now() - SignedDuration::from_mins(minutes)).into(),
        ],
    ))
    .await
    .unwrap();
    id
}

/// FND-42: a pass reads on from where the last one stopped, with a little again for changes that commit late.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_subscription_pass_reads_new_events_only_and_loses_no_late_one() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    s.db.batch("UPDATE subscriptions SET status = 'off', ended_at = now() WHERE status = 'active'")
        .await
        .unwrap();
    let service = SubscriptionService::new(s.db.clone());
    // Nobody listens on this port: what is queued stays queued.
    let sub = service
        .create(
            "appointment",
            "http://127.0.0.1:9/hook",
            None,
            "Admin A",
            &UserContext::system(),
        )
        .await
        .unwrap()
        .id;
    s.db.run(Stmt::new(
        "UPDATE subscriptions SET created_at = now() - interval '2 days' WHERE id = $1",
        [sub.into()],
    ))
    .await
    .unwrap();

    // The first pass reads from the beginning.
    let old = event(&s.db, 600).await;
    service.tick(Timestamp::now()).await.unwrap();
    assert!(queued(&s.db, sub).await.contains(&old));

    // The next does not look at the old ones again: one whose delivery is gone is not queued a second time.
    s.db.run(Stmt::new(
        "DELETE FROM subscription_deliveries WHERE outbox_event_id = $1",
        [old.into()],
    ))
    .await
    .unwrap();
    // Stamped ten minutes before the last pass, committed after it.
    let late = event(&s.db, 10).await;
    let new = event(&s.db, 0).await;
    service.tick(Timestamp::now()).await.unwrap();
    let now = queued(&s.db, sub).await;
    assert!(now.contains(&late) && now.contains(&new));
    assert!(!now.contains(&old));

    // An event replayed from the dead letters keeps its old time, and is told all the same.
    let dead = Uuid::new_v4();
    s.db.run(Stmt::new(
        "INSERT INTO outbox_dead_letters (id, original_id, event_type, payload, retry_count, last_error, created_at, dead_lettered_at) \
         VALUES ($1, $2, 'AppointmentBooked', $3, 10, 'refused', now() - interval '9 hours', now())",
        [
            dead.into(),
            Uuid::new_v4().into(),
            serde_json::json!({"appointment_id": Uuid::new_v4()}).into(),
        ],
    ))
    .await
    .unwrap();
    let replayed = DeadLetterRepository::replay(&s.db, dead).await.unwrap();
    service.tick(Timestamp::now()).await.unwrap();
    assert!(queued(&s.db, sub).await.contains(&replayed));
    service.end(sub, &UserContext::system()).await.unwrap();
}
