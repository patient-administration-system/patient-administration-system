//! OEMR-4 (FR-240): an appointment that has ended still booked or arrived, with no outcome recorded, becomes one
//! work item in the booking queue, due by the next working day; recording the outcome closes it; the queue changes
//! nothing on the appointment. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use jiff::{SignedDuration, Timestamp};
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use patient_administration_system::models::appointment::{Appointment, AppointmentStatus};
use patient_administration_system::work_queue::WorkQueueService;
use uuid::Uuid;

async fn appointment(db: &Pool, ends: Timestamp, status: AppointmentStatus) -> Uuid {
    let mut a = Appointment::new(Uuid::new_v4(), ends - SignedDuration::from_mins(30), ends);
    a.status = status;
    AppointmentRepository::create(db, &a).await.unwrap();
    a.id
}

/// The no-outcome items for an appointment: (status, queue, due).
async fn items(db: &Pool, appointment: Uuid) -> Vec<(String, String, Timestamp)> {
    db.all(Stmt::new(
        "SELECT status, queue, due_at FROM work_items WHERE kind = 'no_outcome' AND source_id = $1",
        [appointment.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|r| {
        (
            r.col("status").unwrap(),
            r.col("queue").unwrap(),
            r.col("due_at").unwrap(),
        )
    })
    .collect()
}

async fn snapshot(db: &Pool, id: Uuid) -> serde_json::Value {
    db.one(Stmt::new(
        "SELECT to_jsonb(a) AS row FROM appointments a WHERE id = $1",
        [id.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .col("row")
    .unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_ended_appointment_with_no_outcome_opens_one_item_until_the_outcome_is_recorded() {
    let db = common::build_state(&common::database_url().unwrap())
        .await
        .db;
    let queue = WorkQueueService::new(db.clone());
    let now = Timestamp::now();
    let ended = now - SignedDuration::from_hours(2);

    let open_one = appointment(&db, ended, AppointmentStatus::Booked).await;
    let arrived = appointment(&db, ended, AppointmentStatus::Booked).await;
    db.run(Stmt::new(
        "UPDATE appointments SET status = 'arrived', arrived_at = $2 WHERE id = $1",
        [
            arrived.into(),
            (ended - SignedDuration::from_mins(40)).into(),
        ],
    ))
    .await
    .unwrap();
    let attended = appointment(&db, ended, AppointmentStatus::Fulfilled).await;
    let to_come = appointment(
        &db,
        now + SignedDuration::from_hours(2),
        AppointmentStatus::Booked,
    )
    .await;
    let long_ago = appointment(
        &db,
        now - SignedDuration::from_hours(24 * 30),
        AppointmentStatus::Booked,
    )
    .await;
    let before = snapshot(&db, open_one).await;

    // Twice: still one item each.
    queue.sync(now).await.unwrap();
    queue.sync(now).await.unwrap();

    for id in [open_one, arrived] {
        let i = items(&db, id).await;
        assert_eq!(i.len(), 1, "{id}: {i:?}");
        assert_eq!(i[0].0, "open");
        assert_eq!(i[0].1, "booking");
        // By the end of the next working day: after it ended, and at most four days on (over a long weekend).
        assert!(
            i[0].2 > ended && i[0].2 <= ended + SignedDuration::from_hours(24 * 4),
            "{i:?}"
        );
    }
    for (id, why) in [
        (attended, "an outcome is recorded"),
        (to_come, "it has not happened yet"),
        (long_ago, "it ended before the window"),
    ] {
        assert!(items(&db, id).await.is_empty(), "no item when {why}");
    }
    assert_eq!(
        snapshot(&db, open_one).await,
        before,
        "the queue changed the appointment"
    );

    // A person records the outcome: the item closes at the next sync.
    db.run(Stmt::new(
        "UPDATE appointments SET status = 'no_show', updated_at = now() WHERE id = $1",
        [open_one.into()],
    ))
    .await
    .unwrap();
    queue
        .sync(now + SignedDuration::from_mins(1))
        .await
        .unwrap();
    assert_eq!(items(&db, open_one).await[0].0, "closed");
    assert_eq!(items(&db, arrived).await[0].0, "open", "the other stays");

    // An open item outlives the window: weeks later, with nothing recorded, it is still open.
    queue
        .sync(now + SignedDuration::from_hours(24 * 30))
        .await
        .unwrap();
    assert_eq!(
        items(&db, arrived).await[0].0,
        "open",
        "an item never closes by growing old"
    );
}
