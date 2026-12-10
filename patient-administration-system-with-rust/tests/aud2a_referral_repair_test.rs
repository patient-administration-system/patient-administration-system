//! AUD-2a: migration 76 gives back the referral to appointments that were moved before a move carried it, only
//! where the database recorded which appointment replaced which, and records both what it filled and what it
//! could not. Needs PostgreSQL: `cargo test -- --ignored`. Makes its own database on the server
//! `DATABASE_URL` points at.

use crate::common;

use sqlx::{Connection, Executor, PgConnection, PgPool};
use uuid::Uuid;

const BEFORE: i64 = 20_261_128_000_075;
const REPAIR: i64 = 20_261_205_000_076;

fn with_database(url: &str, name: &str) -> String {
    let (base, _) = url.rsplit_once('/').expect("a database name");
    format!("{base}/{name}")
}

async fn appointment(
    pool: &PgPool,
    person: Uuid,
    status: &str,
    referral: Option<Uuid>,
    age_minutes: i32,
) -> Uuid {
    let id = Uuid::new_v4();
    let reason = (status == "cancelled").then_some("rescheduled");
    sqlx::query(
        "INSERT INTO appointments (id, person_id, start_datetime, end_datetime, status, cancellation_reason, \
         referral_id, created_at, updated_at) VALUES ($1, $2, now() + interval '7 days', \
         now() + interval '7 days 15 minutes', $3, $4, $5, now() - make_interval(mins => $6), now())",
    )
    .bind(id)
    .bind(person)
    .bind(status)
    .bind(reason)
    .bind(referral)
    .bind(age_minutes)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// What a chosen rebooking offer left behind: an audit row on the old appointment naming the new one.
async fn offer_move(pool: &PgPool, old: Uuid, new: Uuid) {
    sqlx::query(
        "INSERT INTO audit_log (id, entity_type, entity_id, action, new_value) \
         VALUES ($1, 'appointment', $2, 'rebook_offer_chosen', $3)",
    )
    .bind(Uuid::new_v4())
    .bind(old)
    .bind(serde_json::json!({ "new_appointment_id": new }))
    .execute(pool)
    .await
    .unwrap();
}

/// What a patient's rebooking reply left behind.
async fn reply_move(pool: &PgPool, person: Uuid, old: Uuid, new: Uuid, status: &str) {
    sqlx::query(
        "INSERT INTO inbound_replies (id, message_id, action, appointment_id, person_id, status, \
         new_appointment_id, received_at) VALUES ($1, $2, 'rebook', $3, $4, $5, $6, now())",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4().to_string())
    .bind(old)
    .bind(person)
    .bind(status)
    .bind(new)
    .execute(pool)
    .await
    .unwrap();
}

async fn referral_of(pool: &PgPool, id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT referral_id FROM appointments WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn recorded(pool: &PgPool, action: &str) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT entity_id FROM audit_log WHERE action = $1")
            .bind(action)
            .fetch_all(pool)
            .await
            .unwrap();
    ids.sort();
    ids
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

async fn check(pool: &PgPool) {
    migration::up_to(pool, BEFORE).await.unwrap();
    let person = Uuid::new_v4();
    let someone_else = Uuid::new_v4();
    let [r1, r2, r3, r4, r5] = [(); 5].map(|()| Uuid::new_v4());

    // Moved by choosing an offer.
    let old1 = appointment(pool, person, "cancelled", Some(r1), 60).await;
    let new1 = appointment(pool, person, "booked", None, 50).await;
    offer_move(pool, old1, new1).await;
    // Moved twice by reply: the link is carried down the chain.
    let old2 = appointment(pool, person, "cancelled", Some(r2), 60).await;
    let mid2 = appointment(pool, person, "cancelled", None, 50).await;
    let new2 = appointment(pool, person, "booked", None, 40).await;
    reply_move(pool, person, old2, mid2, "applied").await;
    reply_move(pool, person, mid2, new2, "applied").await;
    // Moved with no record of what replaced it (a proxy's move).
    let old3 = appointment(pool, person, "cancelled", Some(r3), 60).await;
    let new3 = appointment(pool, person, "booked", None, 50).await;
    // A refused reply moved nothing.
    let old4 = appointment(pool, person, "cancelled", Some(r4), 60).await;
    let other4 = appointment(pool, person, "booked", None, 50).await;
    reply_move(pool, person, old4, other4, "rejected").await;
    // A record that crosses two patients is not believed.
    let old5 = appointment(pool, person, "cancelled", Some(r5), 60).await;
    let new5 = appointment(pool, someone_else, "booked", None, 50).await;
    offer_move(pool, old5, new5).await;

    migration::up_to(pool, REPAIR).await.unwrap();

    assert_eq!(referral_of(pool, new1).await, Some(r1));
    assert_eq!(referral_of(pool, mid2).await, Some(r2));
    assert_eq!(referral_of(pool, new2).await, Some(r2));
    for untouched in [new3, other4, new5] {
        assert_eq!(referral_of(pool, untouched).await, None);
    }
    let filled = sorted(vec![new1, mid2, new2]);
    let unproven = sorted(vec![old3, old4, old5]);
    assert_eq!(recorded(pool, "referral_restored").await, filled);
    assert_eq!(recorded(pool, "referral_not_restored").await, unproven);

    // Reverted and applied again, nothing is recorded twice.
    migration::down(pool, 1).await.unwrap();
    migration::up_to(pool, REPAIR).await.unwrap();
    assert_eq!(recorded(pool, "referral_restored").await, filled);
    assert_eq!(recorded(pool, "referral_not_restored").await, unproven);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_moved_appointment_gets_its_referral_back_only_where_the_move_was_recorded() {
    let url = common::database_url().unwrap();
    let name = format!("pas_aud2a_{}", Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&url).await.unwrap();
    admin
        .execute(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .await
        .unwrap();
    let pool = PgPool::connect(&with_database(&url, &name)).await.unwrap();
    check(&pool).await;
    pool.close().await;
    admin
        .execute(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
        )))
        .await
        .unwrap();
}
