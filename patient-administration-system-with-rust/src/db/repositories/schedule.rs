//! schedule repository

use crate::db::sql::{Conn, Stmt, Table};
use jiff::Timestamp;
use uuid::Uuid;

use crate::db::entities::schedule;
use crate::models::schedule::{Schedule, ScheduleOwner};
use crate::{Error, Result};

pub struct ScheduleRepository;

/// String constants used for the polymorphic `owner_kind` column.
pub mod owner_kind {
    pub const PRACTITIONER: &str = "practitioner";
    pub const BED: &str = "bed";
    pub const ROOM: &str = "room";
    pub const EQUIPMENT: &str = "equipment";
    pub const NAMES: [&str; 4] = [PRACTITIONER, BED, ROOM, EQUIPMENT];
}

impl ScheduleRepository {
    pub async fn create<C: Conn>(conn: &C, s: &Schedule) -> Result<Schedule> {
        let am = to_row(s);
        am.insert(conn).await?;
        Ok(s.clone())
    }

    /// Lock the owner of a schedule (the clinician, room or equipment) until the transaction ends, so that two
    /// changes to their time, on any of their schedules, take turns. Slots are locked first, then the owner.
    pub async fn lock_owner<C: Conn>(conn: &C, id: Uuid) -> Result<()> {
        conn.run(Stmt::new(
            "SELECT pg_advisory_xact_lock(hashtextextended(owner_kind || ':' || owner_id::text, 0)) \
             FROM schedules WHERE id = $1",
            [id.into()],
        ))
        .await?;
        Ok(())
    }

    pub async fn find_by_id<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Schedule>> {
        let m = conn
            .one_as::<schedule::Model>(Stmt::new(
                "SELECT * FROM schedules WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        m.map(from_model).transpose()
    }

    /// List schedules whose `(owner_kind, owner_id)` matches the given owner.
    pub async fn list_by_owner<C: Conn>(
        conn: &C,
        owner_kind: &str,
        owner_id: Uuid,
    ) -> Result<Vec<Schedule>> {
        let rows = conn
            .all_as::<schedule::Model>(Stmt::new(
                "SELECT * FROM schedules WHERE owner_kind = $1 AND owner_id = $2",
                [owner_kind.into(), owner_id.into()],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }

    /// Full replace by id. Returns `Error::NotFound` when the row is
    /// missing. Used by the FHIR R5 `PUT /fhir/Schedule/{id}`
    /// surface (v0.21).
    pub async fn update<C: Conn>(conn: &C, s: &Schedule) -> Result<Schedule> {
        let existing = conn
            .one_as::<schedule::Model>(Stmt::new(
                "SELECT * FROM schedules WHERE id = $1 LIMIT 1",
                [s.id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("schedule {}", s.id)))?;
        let (kind, owner_id) = owner_to_kind_and_id(&s.owner);
        let mut am = existing.patch();
        am.set("owner_kind", kind.to_string());
        am.set("owner_id", owner_id);
        am.set("service_type", s.service_type.clone());
        am.set("active", s.active);
        am.set("updated_at", jiff::Timestamp::now());
        am.update(conn).await?;
        Ok(s.clone())
    }

    /// Hard delete by id. Schedules do **not** carry a `deleted_at`
    /// column — invariant §5.3 restricts soft delete to patients,
    /// encounters, and appointments. Returns `Error::NotFound` when
    /// the row is missing. Used by `DELETE /fhir/Schedule/{id}`
    /// (v0.21). A schedule that has slots stays: they would belong to nothing (FND-106).
    pub async fn delete<C: Conn>(conn: &C, id: Uuid) -> Result<()> {
        let slots = conn
            .one(Stmt::new(
                "SELECT 1 AS one FROM slots WHERE schedule_id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        if slots.is_some() {
            return Err(Error::conflict(format!(
                "schedule {id} has slots; delete them first, or make the schedule inactive"
            )));
        }
        let r = conn
            .run(Stmt::new(
                "DELETE FROM schedules WHERE id = $1",
                [id.into()],
            ))
            .await?;
        if r.rows_affected() == 0 {
            return Err(Error::not_found(format!("schedule {id}")));
        }
        Ok(())
    }
}

// --- conversion helpers ---

fn owner_to_kind_and_id(owner: &ScheduleOwner) -> (&'static str, Uuid) {
    match owner {
        ScheduleOwner::Practitioner(id) => (owner_kind::PRACTITIONER, *id),
        ScheduleOwner::Bed(id) => (owner_kind::BED, *id),
        ScheduleOwner::Room(id) => (owner_kind::ROOM, *id),
        ScheduleOwner::Equipment(id) => (owner_kind::EQUIPMENT, *id),
    }
}

fn owner_from_kind_and_id(kind: &str, id: Uuid) -> Result<ScheduleOwner> {
    match kind {
        owner_kind::PRACTITIONER => Ok(ScheduleOwner::Practitioner(id)),
        owner_kind::BED => Ok(ScheduleOwner::Bed(id)),
        owner_kind::ROOM => Ok(ScheduleOwner::Room(id)),
        owner_kind::EQUIPMENT => Ok(ScheduleOwner::Equipment(id)),
        other => Err(Error::internal(format!(
            "unknown schedule owner kind: {other}"
        ))),
    }
}

/// One page of schedules for a bulk export (OEMR-7): changed by `until` and, when `since` is given, after it;
/// after `after` in id order, so a page never repeats or skips a row.
pub async fn list_for_export<C: Conn>(
    conn: &C,
    since: Option<Timestamp>,
    until: Timestamp,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Schedule>> {
    let rows = conn
        .all_as::<schedule::Model>(Stmt::new(
            "SELECT * FROM schedules WHERE updated_at <= $1 \
               AND ($2::timestamptz IS NULL OR updated_at > $2) AND ($3::uuid IS NULL OR id > $3) \
             ORDER BY id LIMIT $4",
            [until.into(), since.into(), after.into(), limit.into()],
        ))
        .await?;
    rows.into_iter().map(from_model).collect()
}

fn to_row(s: &Schedule) -> schedule::Model {
    let (kind, owner_id) = owner_to_kind_and_id(&s.owner);
    schedule::Model {
        id: s.id,
        owner_kind: kind.to_string(),
        owner_id,
        service_type: s.service_type.clone(),
        active: s.active,
        created_at: s.created_at,
        updated_at: s.updated_at,
    }
}

fn from_model(m: schedule::Model) -> Result<Schedule> {
    Ok(Schedule {
        id: m.id,
        owner: owner_from_kind_and_id(&m.owner_kind, m.owner_id)?,
        service_type: m.service_type,
        active: m.active,
        created_at: m.created_at,
        updated_at: m.updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_schedule_roundtrip_via_row() {
        let s = Schedule::new(
            ScheduleOwner::Practitioner(Uuid::new_v4()),
            "general".into(),
        );
        let am = to_row(&s);
        let m = schedule::Model {
            id: am.id,
            owner_kind: am.owner_kind.clone(),
            owner_id: am.owner_id,
            service_type: am.service_type.clone(),
            active: am.active,
            created_at: am.created_at,
            updated_at: am.updated_at,
        };
        let back = from_model(m).expect("from_model");
        assert_eq!(back.id, s.id);
        assert_eq!(back.owner, s.owner);
        assert_eq!(back.service_type, "general");
        assert!(back.active);
    }

    #[test]
    fn every_owner_round_trips_through_its_kind_and_an_unknown_kind_is_refused() {
        let id = Uuid::new_v4();
        for owner in [
            ScheduleOwner::Practitioner(id),
            ScheduleOwner::Bed(id),
            ScheduleOwner::Room(id),
            ScheduleOwner::Equipment(id),
        ] {
            let (kind, back_id) = owner_to_kind_and_id(&owner);
            assert_eq!(owner_from_kind_and_id(kind, back_id).unwrap(), owner);
        }
        assert!(owner_from_kind_and_id("spaceship", id).is_err());
    }
}
