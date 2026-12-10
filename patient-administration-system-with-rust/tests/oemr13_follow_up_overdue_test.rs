//! OEMR-13: a waiting-list entry past its follow-up target with nothing booked becomes one work item in the booking
//! queue; an entry booked or not yet due opens none; booking the entry, or giving it a later target, closes the
//! item; the queue changes nothing on the entry (NFR-11). Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use jiff::{Timestamp, civil::Date};
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use patient_administration_system::work_queue::WorkQueueService;
use uuid::Uuid;

/// A waiting-list entry with a follow-up target.
async fn entry(db: &Pool, status: &str, target: Date) -> Uuid {
    let id = Uuid::new_v4();
    db.run(Stmt::new(
        "INSERT INTO waitlist_entries (id, person_id, target_service, priority, status, created_at, updated_at, \
           follow_up_target, follow_up_target_set_by) \
         VALUES ($1, $2, 'oemr13', 'routine', $3, now() - interval '60 days', now(), $4, 'Clinic coordinator')",
        [id.into(), Uuid::new_v4().into(), status.into(), target.into()],
    ))
    .await
    .unwrap();
    id
}

/// The overdue-follow-up items for an entry: (status, queue, subject kind).
async fn items(db: &Pool, entry: Uuid) -> Vec<(String, String, String)> {
    db.all(Stmt::new(
        "SELECT status, queue, subject_kind FROM work_items WHERE kind = 'follow_up_overdue' AND source_id = $1",
        [entry.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|r| {
        (
            r.col("status").unwrap(),
            r.col("queue").unwrap(),
            r.col("subject_kind").unwrap(),
        )
    })
    .collect()
}

async fn snapshot(db: &Pool, id: Uuid) -> serde_json::Value {
    db.one(Stmt::new(
        "SELECT to_jsonb(w) AS row FROM waitlist_entries w WHERE id = $1",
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
async fn a_follow_up_past_its_target_with_nothing_booked_opens_one_item_until_it_is_booked() {
    let db = common::build_state(&common::database_url().unwrap())
        .await
        .db;
    let queue = WorkQueueService::new(db.clone());
    let tz = patient_administration_system::inbound::messages::timezone().unwrap();
    let today = Timestamp::now().to_zoned_datetime(tz).date();
    let days = patient_administration_system::time::days;

    let overdue = entry(&db, "waiting", today - days(7)).await;
    let rebooked_later = entry(&db, "waiting", today - days(3)).await;
    let booked = entry(&db, "booked", today - days(7)).await;
    let due_today = entry(&db, "waiting", today).await;
    let not_yet = entry(&db, "waiting", today + days(7)).await;
    let before = snapshot(&db, overdue).await;

    queue.sync(Timestamp::now()).await.unwrap();
    queue.sync(Timestamp::now()).await.unwrap();
    let open = vec![(
        "open".to_string(),
        "booking".to_string(),
        "waitlist_entry".to_string(),
    )];
    assert_eq!(
        items(&db, overdue).await,
        open,
        "one item, however often the queue runs"
    );
    assert_eq!(items(&db, rebooked_later).await, open);
    for none in [booked, due_today, not_yet] {
        assert!(items(&db, none).await.is_empty(), "no item for {none}");
    }
    assert_eq!(
        snapshot(&db, overdue).await,
        before,
        "the queue changed the entry"
    );

    // Booked: the item closes. Given a later target: it closes too.
    db.run(Stmt::new(
        "UPDATE waitlist_entries SET status = 'booked' WHERE id = $1",
        [overdue.into()],
    ))
    .await
    .unwrap();
    db.run(Stmt::new(
        "UPDATE waitlist_entries SET follow_up_target = $2 WHERE id = $1",
        [rebooked_later.into(), (today + days(14)).into()],
    ))
    .await
    .unwrap();
    queue.sync(Timestamp::now()).await.unwrap();
    let closed = vec![(
        "closed".to_string(),
        "booking".to_string(),
        "waitlist_entry".to_string(),
    )];
    assert_eq!(items(&db, overdue).await, closed);
    assert_eq!(items(&db, rebooked_later).await, closed);
}
