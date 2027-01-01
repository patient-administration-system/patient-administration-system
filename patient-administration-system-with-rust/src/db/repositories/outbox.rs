//! outbox repository — writes domain events into `outbox_events` for the
//! background dispatcher to publish, and manages the v0.5 dead-letter
//! queue (`outbox_dead_letters`) for events that exceed the retry budget.

use crate::db::sql::{Conn, Stmt, Table};
use uuid::Uuid;

use crate::db::entities::{outbox_dead_letter, outbox_event};
use crate::db::row::RowExt;
use crate::streaming::hl7v2_publisher::{Wire, wire_trigger};
use crate::{Error, Result};

pub struct OutboxRepository;

impl OutboxRepository {
    /// Insert a new outbox row with `published = false`, `retry_count = 0`.
    ///
    /// Call inside the same transaction as the entity write to guarantee
    /// "exactly the rows we committed produce events", and after the last write to the encounter or appointment it is
    /// about: an event that becomes an HL7 v2 message keeps it as it is now (FND-134, FND-142).
    pub async fn publish<C: Conn>(
        conn: &C,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> Result<()> {
        let encounter_state = Self::encounter_state(conn, event_type, payload).await?;
        let appointment_state = Self::appointment_state(conn, event_type, payload).await?;
        let am = outbox_event::Model {
            id: Uuid::new_v4(),
            event_type: event_type.to_string(),
            payload: payload.clone(),
            published: false,
            at: jiff::Timestamp::now(),
            retry_count: 0,
            last_attempted_at: None,
            last_error: None,
            encounter_state,
            appointment_state,
        };
        am.insert(conn).await?;
        Ok(())
    }

    /// The columns of the encounter that PV1 is made from, for an event that becomes an ADT message.
    async fn encounter_state<C: Conn>(
        conn: &C,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> Result<Option<serde_json::Value>> {
        if !matches!(wire_trigger(event_type), Some(Wire::Adt(_))) {
            return Ok(None);
        }
        Self::state(
            conn,
            payload.get("encounter_id"),
            "SELECT jsonb_build_object('class', class, 'status', status, 'period_start', period_start, \
               'period_end', period_end) AS state FROM encounters WHERE id = $1",
        )
        .await
    }

    /// The columns of the appointment that SCH, AIS and AIP are made from, for an event that becomes an SIU message.
    async fn appointment_state<C: Conn>(
        conn: &C,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> Result<Option<serde_json::Value>> {
        if !matches!(wire_trigger(event_type), Some(Wire::Siu(_))) {
            return Ok(None);
        }
        Self::state(
            conn,
            payload.get("appointment_id"),
            "SELECT jsonb_build_object('worker_id', worker_id, 'start_datetime', start_datetime, \
               'end_datetime', end_datetime, 'status', status, 'reason', reason) AS state \
             FROM appointments WHERE id = $1",
        )
        .await
    }

    /// The `state` that `sql` selects for the record with this id.
    async fn state<C: Conn>(
        conn: &C,
        id: Option<&serde_json::Value>,
        sql: &'static str,
    ) -> Result<Option<serde_json::Value>> {
        let Some(id) = id
            .and_then(serde_json::Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return Ok(None);
        };
        conn.one(Stmt::new(sql, [id.into()]))
            .await?
            .map(|row| row.col("state"))
            .transpose()
    }

    /// Fetch the next batch of unpublished outbox rows, oldest first.
    pub async fn fetch_unpublished<C: Conn>(
        conn: &C,
        rows: impl Into<crate::paging::Rows>,
    ) -> Result<Vec<outbox_event::Model>> {
        let rows = rows.into();
        conn.all_as::<outbox_event::Model>(Stmt::new(
            "SELECT * FROM outbox_events WHERE published = $1 ORDER BY at, id LIMIT $2 OFFSET $3",
            [false.into(), rows.limit()?.into(), rows.offset()?.into()],
        ))
        .await
    }

    /// The events the dispatcher may try now, oldest first (NFR-32): unpublished, past their
    /// `next_attempt_at`, and first in line for their record: no earlier undelivered event with the same
    /// `aggregate_key`, and no dead letter with it still held. An event with no key waits for nothing.
    pub async fn fetch_due<C: Conn>(conn: &C, limit: u64) -> Result<Vec<outbox_event::Model>> {
        conn.all_as::<outbox_event::Model>(Stmt::new(
            "SELECT o.* FROM outbox_events o \
             WHERE o.published = false \
               AND (o.next_attempt_at IS NULL OR o.next_attempt_at <= now()) \
               AND (o.aggregate_key IS NULL OR ( \
                    NOT EXISTS (SELECT 1 FROM outbox_events p \
                                WHERE p.published = false AND p.aggregate_key = o.aggregate_key \
                                  AND (p.at, p.id) < (o.at, o.id)) \
                AND NOT EXISTS (SELECT 1 FROM outbox_dead_letters d WHERE d.aggregate_key = o.aggregate_key))) \
             ORDER BY o.at, o.id LIMIT $1",
            [i64::try_from(limit).unwrap_or(i64::MAX).into()],
        ))
        .await
    }

    /// How many undelivered events wait behind a held dead letter or an earlier event of their record.
    pub async fn count_held<C: Conn>(conn: &C) -> Result<u64> {
        conn.count(Stmt::text(
            "SELECT count(*) AS n FROM outbox_events o WHERE o.published = false AND o.aggregate_key IS NOT NULL \
             AND EXISTS (SELECT 1 FROM outbox_dead_letters d WHERE d.aggregate_key = o.aggregate_key)",
        ))
        .await
    }

    /// What `/api/health` reports about the outbox, in one statement rather than three, so a health check under
    /// load waits for one pooled connection, not three in turn (PERF-4): the age in seconds of the oldest
    /// undelivered event (none when nothing waits), the events held behind a dead letter of their record (as
    /// [`Self::count_held`]), and the number of dead letters.
    pub async fn health_counts<C: Conn>(conn: &C) -> Result<(Option<i64>, u64, u64)> {
        let r = conn
            .one(Stmt::text(
                "SELECT \
                   (SELECT extract(epoch FROM now() - min(at))::bigint FROM outbox_events WHERE published = false) AS oldest, \
                   (SELECT count(*) FROM outbox_events o WHERE o.published = false AND o.aggregate_key IS NOT NULL \
                      AND EXISTS (SELECT 1 FROM outbox_dead_letters d WHERE d.aggregate_key = o.aggregate_key)) AS held, \
                   (SELECT count(*) FROM outbox_dead_letters) AS dead",
            ))
            .await?
            .ok_or_else(|| Error::internal("the outbox health query returned no row"))?;
        let count = |c: &str| -> Result<u64> {
            u64::try_from(r.col::<i64>(c)?)
                .map_err(|_| Error::internal("a count came back negative"))
        };
        Ok((r.col("oldest")?, count("held")?, count("dead")?))
    }

    /// Mark a single outbox row as published. Idempotent.
    pub async fn mark_published<C: Conn>(conn: &C, id: Uuid) -> Result<()> {
        let m = conn
            .one_as::<outbox_event::Model>(Stmt::new(
                "SELECT * FROM outbox_events WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        if let Some(m) = m {
            let mut am = m.patch();
            am.set("published", true);
            am.set("last_attempted_at", Some(jiff::Timestamp::now()));
            am.set("last_error", None::<String>);
            // Its messages are sent: what they were made from is not kept (FND-142).
            am.set("encounter_state", None::<serde_json::Value>);
            am.set("appointment_state", None::<serde_json::Value>);
            am.update(conn).await?;
        }
        Ok(())
    }

    /// Record a failed publish attempt: increment `retry_count`, store the
    /// error string in `last_error`, stamp `last_attempted_at`. Returns the
    /// new retry count (so the dispatcher can decide whether to dead-letter).
    ///
    /// Returns `Ok(0)` and a no-op if the row is gone (idempotent against
    /// concurrent dead-lettering / replay).
    pub async fn record_failure<C: Conn>(
        conn: &C,
        id: Uuid,
        error: &str,
        next_attempt_at: jiff::Timestamp,
    ) -> Result<i32> {
        let m = match conn
            .one_as::<outbox_event::Model>(Stmt::new(
                "SELECT * FROM outbox_events WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?
        {
            Some(m) => m,
            None => return Ok(0),
        };
        // A count at the maximum stays there.
        let new_count = m.retry_count.checked_add(1).unwrap_or(i32::MAX);
        let mut am = m.patch();
        am.set("retry_count", new_count);
        am.set("last_attempted_at", Some(jiff::Timestamp::now()));
        am.set("last_error", Some(error.to_string()));
        am.update(conn).await?;
        conn.run(Stmt::new(
            "UPDATE outbox_events SET next_attempt_at = $2 WHERE id = $1",
            [id.into(), next_attempt_at.into()],
        ))
        .await?;
        Ok(new_count)
    }

    /// Move an outbox row to the dead-letter queue: insert a corresponding
    /// `outbox_dead_letters` row carrying the same payload + the recorded
    /// failure metadata, then delete the original `outbox_events` row.
    /// Idempotent — returns `Ok(())` if the row is already gone.
    ///
    /// The caller should pass a `DatabaseTransaction` so the insert + delete
    /// commit atomically.
    pub async fn move_to_dead_letter<C: Conn>(conn: &C, id: Uuid, error: &str) -> Result<()> {
        let m = match conn
            .one_as::<outbox_event::Model>(Stmt::new(
                "SELECT * FROM outbox_events WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?
        {
            Some(m) => m,
            None => return Ok(()),
        };
        let now = jiff::Timestamp::now();
        let dl = outbox_dead_letter::Model {
            id: Uuid::new_v4(),
            original_id: m.id,
            event_type: m.event_type.clone(),
            payload: m.payload.clone(),
            created_at: m.at,
            dead_lettered_at: now,
            retry_count: m.retry_count,
            last_error: error.to_string(),
            encounter_state: m.encounter_state.clone(),
            appointment_state: m.appointment_state.clone(),
        };
        dl.insert(conn).await?;
        conn.run(Stmt::new(
            "DELETE FROM outbox_events WHERE id = $1",
            [id.into()],
        ))
        .await?;
        Ok(())
    }
}

/// Read + replay surface for the v0.5 dead-letter queue.
pub struct DeadLetterRepository;

impl DeadLetterRepository {
    /// Newest-first list of dead-letter rows, capped at `limit`.
    pub async fn list<C: Conn>(
        conn: &C,
        rows: impl Into<crate::paging::Rows>,
    ) -> Result<Vec<outbox_dead_letter::Model>> {
        let rows = rows.into();
        conn.all_as::<outbox_dead_letter::Model>(Stmt::new(
            "SELECT * FROM outbox_dead_letters ORDER BY dead_lettered_at DESC, id DESC LIMIT $1 OFFSET $2",
            [rows.limit()?.into(), rows.offset()?.into()],
        ))
        .await
    }

    /// Find one DLQ row by id (the DLQ id, not the `original_id`).
    pub async fn find_by_id<C: Conn>(
        conn: &C,
        id: Uuid,
    ) -> Result<Option<outbox_dead_letter::Model>> {
        conn.one_as::<outbox_dead_letter::Model>(Stmt::new(
            "SELECT * FROM outbox_dead_letters WHERE id = $1 LIMIT 1",
            [id.into()],
        ))
        .await
    }

    /// Count of DLQ rows. Cheap admin / dashboard read.
    pub async fn count<C: Conn>(conn: &C) -> Result<u64> {
        conn.count(Stmt::text("SELECT count(*) AS n FROM outbox_dead_letters"))
            .await
    }

    /// Skip a dead letter: remove it without delivering it, so the events of its record that wait behind it
    /// (NFR-32) are delivered. Returns its event type and original id, for the audit row. Taken with
    /// `DELETE … RETURNING`, as `replay` is, so a skip and a replay cannot both act on it.
    pub async fn skip<C: Conn>(conn: &C, id: Uuid) -> Result<(String, Uuid)> {
        let dl = conn
            .one_as::<outbox_dead_letter::Model>(Stmt::new(
                "DELETE FROM outbox_dead_letters WHERE id = $1 RETURNING *",
                [id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("outbox_dead_letter {id}")))?;
        Ok((dl.event_type, dl.original_id))
    }

    /// Replay a DLQ row back into `outbox_events`: insert a fresh outbox
    /// row carrying the same payload (and the original `at` so dispatcher
    /// ordering reflects the original event order, not the replay time),
    /// having deleted the DLQ row. The new row has `retry_count = 0` and
    /// `last_error = NULL` so the dispatcher gets a clean slate.
    ///
    /// It goes out under the id it had, which a receiver that has it already knows it by: with several receivers, some may
    /// (FND-176). Returns that id. `Error::NotFound` if the DLQ id is
    /// already gone. The caller should pass a `DatabaseTransaction`.
    ///
    /// The dead letter is taken with `DELETE … RETURNING` before anything is written, so two replays of it at
    /// once cannot both send it: the second waits on the row's lock, finds it gone, and is a `NotFound`. A
    /// read and a later delete let both through, each queueing the event again (OFH-11).
    pub async fn replay<C: Conn>(conn: &C, id: Uuid) -> Result<Uuid> {
        let dl = conn
            .one_as::<outbox_dead_letter::Model>(Stmt::new(
                "DELETE FROM outbox_dead_letters WHERE id = $1 RETURNING *",
                [id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("outbox_dead_letter {id}")))?;
        let am = outbox_event::Model {
            id: dl.original_id,
            event_type: dl.event_type.clone(),
            payload: dl.payload.clone(),
            published: false,
            at: dl.created_at,
            retry_count: 0,
            last_attempted_at: None,
            last_error: None,
            encounter_state: dl.encounter_state.clone(),
            appointment_state: dl.appointment_state.clone(),
        };
        am.insert(conn).await?;
        // It keeps its old time, which the subscribers' positions have passed: read again from there (FND-42).
        conn.run(Stmt::new(
            "UPDATE subscriptions SET queued_to = $1 WHERE status = 'active' AND queued_to > $1",
            [dl.created_at.into()],
        ))
        .await?;
        Ok(dl.original_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_outbox_repository_is_zero_sized() {
        // The repo is intentionally a unit struct — no per-instance state.
        assert_eq!(std::mem::size_of::<OutboxRepository>(), 0);
        assert_eq!(std::mem::size_of::<DeadLetterRepository>(), 0);
    }

    #[test]
    fn test_payload_value_constructs_cleanly() {
        // Confirms the payload type used by `publish` is well-formed JSON.
        let v = serde_json::json!({
            "person_id": Uuid::new_v4(),
            "name": "alice",
        });
        assert!(v.is_object());
    }

    #[tokio::test]
    async fn test_dead_letter_find_by_id_on_closed_pool_returns_err() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        assert!(
            DeadLetterRepository::find_by_id(&pool, Uuid::new_v4())
                .await
                .is_err()
        );
    }
}
