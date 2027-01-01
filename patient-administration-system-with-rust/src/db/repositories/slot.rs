//! slot repository

use crate::db::sql::{Conn, Stmt, Table};
use jiff::Timestamp;
use uuid::Uuid;

use crate::db::entities::slot;
use crate::models::schedule::{Slot, SlotStatus};
use crate::{Error, Result};

pub struct SlotRepository;

impl SlotRepository {
    pub async fn create<C: Conn>(conn: &C, s: &Slot) -> Result<Slot> {
        let am = to_row(s);
        am.insert(conn).await?;
        Ok(s.clone())
    }

    pub async fn find_by_id<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Slot>> {
        let m = conn
            .one_as::<slot::Model>(Stmt::new(
                "SELECT * FROM slots WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        m.map(from_model).transpose()
    }

    /// Free slots in a schedule that fall fully within `[start, end)`.
    ///
    /// "Fully within" means `start_datetime >= start AND end_datetime <= end`.
    pub async fn find_free_in_range<C: Conn>(
        conn: &C,
        schedule_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<Vec<Slot>> {
        let rows = conn.all_as::<slot::Model>(Stmt::new("SELECT * FROM slots WHERE schedule_id = $1 AND status = $2 AND start_datetime >= $3 AND end_datetime <= $4", [schedule_id.into(), slot_status_to_str(SlotStatus::Free).into(), start.into(), end.into()])).await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Validate the slot status transition and persist.
    pub async fn update_status<C: Conn>(
        conn: &C,
        id: Uuid,
        new_status: SlotStatus,
    ) -> Result<Slot> {
        let m = conn
            .one_as::<slot::Model>(Stmt::new(
                "SELECT * FROM slots WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("slot {id}")))?;
        let current = slot_status_from_str(&m.status)?;
        current.try_transition_to(new_status)?;
        let now = jiff::Timestamp::now();
        let mut am = m.patch();
        am.set("status", slot_status_to_str(new_status).to_string());
        am.set("updated_at", now);
        let updated = am.update(conn).await?;
        from_model(updated)
    }

    /// `SELECT … FOR UPDATE` for a single slot. Use inside a transaction.
    pub async fn select_for_update<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Slot>> {
        let m = conn
            .one_as::<slot::Model>(Stmt::new(
                "SELECT * FROM slots WHERE id = $1 LIMIT 1 FOR UPDATE",
                [id.into()],
            ))
            .await?;
        m.map(from_model).transpose()
    }

    /// Lock the slots of a move, by id, before any of them is read: the one being left, and the new one or those of its
    /// schedule that overlap the new time. An absence locks them in the same order, so neither waits for the other for
    /// ever (FND-171).
    pub async fn lock_for_move<C: Conn>(
        conn: &C,
        old: Uuid,
        new: Option<Uuid>,
        times: Option<(jiff::Timestamp, jiff::Timestamp)>,
    ) -> Result<()> {
        let (start, end) = times.unzip();
        conn.run(Stmt::new(
            "SELECT id FROM slots WHERE id = $1 OR id = $2 OR (start_datetime < $4 AND end_datetime > $3 \
               AND schedule_id = (SELECT schedule_id FROM slots WHERE id = $1)) ORDER BY id FOR UPDATE",
            [old.into(), new.into(), start.into(), end.into()],
        ))
        .await?;
        Ok(())
    }

    /// The slots of `wanted`'s schedule that overlap it, other than `except`, locked. Use inside a transaction.
    pub async fn overlapping_for_update<C: Conn>(
        conn: &C,
        wanted: &Slot,
        except: Uuid,
    ) -> Result<Vec<Slot>> {
        let rows = conn
            .all_as::<slot::Model>(Stmt::new(
                "SELECT * FROM slots WHERE schedule_id = $1 AND start_datetime < $3 AND end_datetime > $2 \
                 AND id <> $4 ORDER BY id FOR UPDATE",
                [
                    wanted.schedule_id.into(),
                    wanted.start_datetime.into(),
                    wanted.end_datetime.into(),
                    except.into(),
                ],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Full replace by id. Used by `PUT /fhir/Slot/{id}` (v0.21). The
    /// `status` column is the only thing protected by the state-
    /// machine validation in `update_status`; full replace skips that
    /// validation, so callers should treat it as an operator-driven
    /// override (e.g. correcting a row that was created with the
    /// wrong start time).
    pub async fn update<C: Conn>(conn: &C, s: &Slot) -> Result<Slot> {
        let existing = conn
            .one_as::<slot::Model>(Stmt::new(
                "SELECT * FROM slots WHERE id = $1 LIMIT 1",
                [s.id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("slot {}", s.id)))?;
        let mut am = existing.patch();
        am.set("schedule_id", s.schedule_id);
        am.set("start_datetime", s.start_datetime);
        am.set("end_datetime", s.end_datetime);
        am.set("status", slot_status_to_str(s.status).to_string());
        am.set("updated_at", jiff::Timestamp::now());
        am.update(conn).await?;
        Ok(s.clone())
    }

    /// Hard delete by id. Slots are not soft-deleted (invariant §5.3).
    /// Used by `DELETE /fhir/Slot/{id}` (v0.21). Returns
    /// `Error::NotFound` when the row is missing.
    pub async fn delete<C: Conn>(conn: &C, id: Uuid) -> Result<()> {
        let r = conn
            .run(Stmt::new("DELETE FROM slots WHERE id = $1", [id.into()]))
            .await?;
        if r.rows_affected() == 0 {
            return Err(Error::not_found(format!("slot {id}")));
        }
        Ok(())
    }
}

// --- conversion helpers ---

pub(crate) fn slot_status_to_str(s: SlotStatus) -> &'static str {
    s.as_str()
}

pub(crate) fn slot_status_from_str(s: &str) -> Result<SlotStatus> {
    s.parse()
        .map_err(|_| Error::internal(format!("unknown slot status: {s}")))
}

/// One page of slots for a bulk export (OEMR-7): changed by `until` and, when `since` is given, after it;
/// after `after` in id order, so a page never repeats or skips a row.
pub async fn list_for_export<C: Conn>(
    conn: &C,
    since: Option<Timestamp>,
    until: Timestamp,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Slot>> {
    let rows = conn
        .all_as::<slot::Model>(Stmt::new(
            "SELECT * FROM slots WHERE updated_at <= $1 \
               AND ($2::timestamptz IS NULL OR updated_at > $2) AND ($3::uuid IS NULL OR id > $3) \
             ORDER BY id LIMIT $4",
            [until.into(), since.into(), after.into(), limit.into()],
        ))
        .await?;
    rows.into_iter().map(from_model).collect()
}

fn to_row(s: &Slot) -> slot::Model {
    slot::Model {
        id: s.id,
        schedule_id: s.schedule_id,
        start_datetime: s.start_datetime,
        end_datetime: s.end_datetime,
        status: slot_status_to_str(s.status).to_string(),
        created_at: s.created_at,
        updated_at: s.updated_at,
    }
}

fn from_model(m: slot::Model) -> Result<Slot> {
    Ok(Slot {
        id: m.id,
        schedule_id: m.schedule_id,
        start_datetime: m.start_datetime,
        end_datetime: m.end_datetime,
        status: slot_status_from_str(&m.status)?,
        created_at: m.created_at,
        updated_at: m.updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_slot_roundtrip_via_row() {
        let start = crate::time::utc(2026, 5, 20, 9, 0, 0);
        let end = crate::time::utc(2026, 5, 20, 10, 0, 0);
        let s = Slot::new(Uuid::new_v4(), start, end);
        let am = to_row(&s);
        let m = slot::Model {
            id: am.id,
            schedule_id: am.schedule_id,
            start_datetime: am.start_datetime,
            end_datetime: am.end_datetime,
            status: am.status.clone(),
            created_at: am.created_at,
            updated_at: am.updated_at,
        };
        let back = from_model(m).expect("from_model");
        assert_eq!(back.id, s.id);
        assert_eq!(back.status, SlotStatus::Free);
        assert_eq!(back.start_datetime, start);
        assert_eq!(back.end_datetime, end);
        assert!(slot_status_from_str("bogus").is_err());
    }

    #[tokio::test]
    async fn test_find_free_in_range_on_closed_pool_returns_err() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let start = crate::time::utc(2026, 5, 20, 9, 0, 0);
        let end = crate::time::utc(2026, 5, 20, 10, 0, 0);
        assert!(
            SlotRepository::find_free_in_range(&pool, Uuid::new_v4(), start, end)
                .await
                .is_err()
        );
    }
}
