//! bed repository
//!
//! Owns the `beds` table. Provides `select_for_update` for the ADT service
//! to lock a bed inside an admit/transfer transaction.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt, Table};
use uuid::Uuid;

use crate::db::entities::{bed, room};
use crate::models::facility::{Bed, BedStatus};
use crate::{Error, Result};

pub struct BedRepository;

/// Where a message says a bed is: the parts of an HL7 v2 `PL` (`WARD^ROOM^BED^FACILITY`). A part that was not sent
/// is `None` and is not compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BedLocation {
    pub ward: Option<String>,
    pub room: Option<String>,
    pub bed: String,
    pub facility: Option<String>,
}

impl BedRepository {
    pub async fn create<C: Conn>(conn: &C, b: &Bed) -> Result<Bed> {
        let am = to_row(b);
        am.insert(conn).await?;
        Ok(b.clone())
    }

    pub async fn find_by_id<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Bed>> {
        let m = conn
            .one_as::<bed::Model>(Stmt::new(
                "SELECT * FROM beds WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        m.map(from_model).transpose()
    }

    /// The one bed that matches every part of the location a message gives (FR-263). A bed code is not unique: two
    /// wards can each have a bed `1`. `None` when no bed matches; a conflict when more than one does.
    pub async fn find_by_location<C: Conn>(conn: &C, at: &BedLocation) -> Result<Option<Bed>> {
        let mut found = conn
            .all_as::<bed::Model>(Stmt::new(
                "SELECT b.* FROM beds b \
                 LEFT JOIN rooms r ON r.id = b.room_id \
                 LEFT JOIN wards w ON w.id = r.ward_id \
                 LEFT JOIN facilities f ON f.id = w.facility_id \
                 WHERE b.code = $1 AND ($2::text IS NULL OR r.code = $2) AND ($3::text IS NULL OR w.code = $3) \
                 AND ($4::text IS NULL OR f.code = $4) ORDER BY b.id LIMIT 2",
                [
                    at.bed.clone().into(),
                    at.room.clone().into(),
                    at.ward.clone().into(),
                    at.facility.clone().into(),
                ],
            ))
            .await?;
        if found.len() > 1 {
            return Err(Error::conflict(
                "more than one bed fits this location; give its ward, room and bed",
            ));
        }
        found.pop().map(from_model).transpose()
    }

    /// Where a bed is, as an outbound message names it (PV1-3).
    pub async fn location_of<C: Conn>(conn: &C, id: Uuid) -> Result<Option<BedLocation>> {
        let row = conn
            .one(Stmt::new(
                "SELECT b.code AS bed, r.code AS room, w.code AS ward, f.code AS facility FROM beds b \
                 LEFT JOIN rooms r ON r.id = b.room_id \
                 LEFT JOIN wards w ON w.id = r.ward_id \
                 LEFT JOIN facilities f ON f.id = w.facility_id WHERE b.id = $1",
                [id.into()],
            ))
            .await?;
        row.map(|row| {
            Ok(BedLocation {
                ward: row.col("ward")?,
                room: row.col("room")?,
                bed: row.col("bed")?,
                facility: row.col("facility")?,
            })
        })
        .transpose()
    }

    /// Whether a patient is in this bed now.
    pub async fn has_patient<C: Conn>(conn: &C, id: Uuid) -> Result<bool> {
        Ok(conn
            .one(Stmt::new(
                "SELECT 1 AS one FROM bed_assignments WHERE bed_id = $1 AND released_at IS NULL",
                [id.into()],
            ))
            .await?
            .is_some())
    }

    /// Record, or take back, that the bed is to close when its patient leaves (FR-266).
    pub async fn set_closure_pending<C: Conn>(conn: &C, id: Uuid, pending: bool) -> Result<Bed> {
        let m = conn
            .one_as::<bed::Model>(Stmt::new(
                "SELECT * FROM beds WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("bed {id}")))?;
        let mut am = m.patch();
        am.set("closure_pending", pending);
        am.set("updated_at", jiff::Timestamp::now());
        from_model(am.update(conn).await?)
    }

    /// The patient has left the bed. It goes to cleaning, or out of service when it was waiting to close. A bed that
    /// is already closed, being cleaned or reserved stays as it is: a bed's state never stops a patient leaving
    /// (FR-266). The second value says whether this closed the bed.
    pub async fn vacate<C: Conn>(conn: &C, id: Uuid) -> Result<(Bed, bool)> {
        let bed = Self::select_for_update(conn, id)
            .await?
            .ok_or_else(|| Error::not_found(format!("bed {id}")))?;
        if bed.closure_pending {
            Self::set_status_unchecked(conn, id, BedStatus::OutOfService).await?;
            return Ok((Self::set_closure_pending(conn, id, false).await?, true));
        }
        if matches!(bed.status, BedStatus::Occupied | BedStatus::Available) {
            let bed = Self::set_status_unchecked(conn, id, BedStatus::Cleaning).await?;
            return Ok((bed, false));
        }
        Ok((bed, false))
    }

    /// Full replace by id (name + room + code). Status updates stay
    /// on the state-machine-protected `update_status` path; this one
    /// is for MFN^M05 master-file changes that touch the location
    /// metadata but not the operational state. Returns `Error::
    /// NotFound` when the row is missing.
    pub async fn update<C: Conn>(conn: &C, b: &Bed) -> Result<Bed> {
        let existing = conn
            .one_as::<bed::Model>(Stmt::new(
                "SELECT * FROM beds WHERE id = $1 LIMIT 1",
                [b.id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("bed {}", b.id)))?;
        let mut am = existing.patch();
        am.set("room_id", b.room_id);
        am.set("name", b.name.clone());
        am.set("code", b.code.clone());
        am.set("updated_at", jiff::Timestamp::now());
        am.update(conn).await?;
        Ok(b.clone())
    }

    /// Validate the bed status transition and persist.
    pub async fn update_status<C: Conn>(conn: &C, id: Uuid, new_status: BedStatus) -> Result<Bed> {
        Self::update_status_if_current(conn, id, new_status, None, false).await
    }

    /// [`Self::update_status`] that, with `lock` set, takes the bed's row lock first and refuses with
    /// `PreconditionFailed` when the bed has changed since the caller read it (OFH-10). `expected` `None`
    /// skips the comparison. The lock is the same one `select_for_update` takes, so it also orders this
    /// against an admission or a hold on the same bed.
    pub async fn update_status_if_current<C: Conn>(
        conn: &C,
        id: Uuid,
        new_status: BedStatus,
        expected: Option<jiff::Timestamp>,
        lock: bool,
    ) -> Result<Bed> {
        let sql = if lock {
            "SELECT * FROM beds WHERE id = $1 LIMIT 1 FOR UPDATE"
        } else {
            "SELECT * FROM beds WHERE id = $1 LIMIT 1"
        };
        let m = conn
            .one_as::<bed::Model>(Stmt::new(sql, [id.into()]))
            .await?
            .ok_or_else(|| Error::not_found(format!("bed {id}")))?;
        if !crate::api::rest::concurrency::is_current(m.updated_at, expected) {
            return Err(Error::precondition_failed(
                "the bed has changed since it was read; read it again",
            ));
        }
        let current = bed_status_from_str(&m.status)?;
        current.try_transition_to(new_status)?;
        let now = jiff::Timestamp::now();
        let mut am = m.patch();
        am.set("status", bed_status_to_str(new_status).to_string());
        am.set("updated_at", now);
        let updated = am.update(conn).await?;
        from_model(updated)
    }

    /// List all beds in a ward. Walks rooms → beds.
    pub async fn list_by_ward<C: Conn>(conn: &C, ward_id: Uuid) -> Result<Vec<Bed>> {
        let room_ids: Vec<Uuid> = conn
            .all_as::<room::Model>(Stmt::new(
                "SELECT * FROM rooms WHERE ward_id = $1",
                [ward_id.into()],
            ))
            .await?
            .into_iter()
            .map(|r| r.id)
            .collect();
        if room_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = conn
            .all_as::<bed::Model>(Stmt::new(
                "SELECT * FROM beds WHERE room_id = ANY($1)",
                [room_ids.into()],
            ))
            .await?;
        rows.into_iter().map(from_model).collect()
    }

    /// `SELECT … FOR UPDATE` on a single bed row. Use inside a
    /// `DatabaseTransaction` so the lock is held until commit.
    pub async fn select_for_update<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Bed>> {
        let m = conn
            .one_as::<bed::Model>(Stmt::new(
                "SELECT * FROM beds WHERE id = $1 LIMIT 1 FOR UPDATE",
                [id.into()],
            ))
            .await?;
        m.map(from_model).transpose()
    }

    /// Force the bed to a target status, bypassing the [`BedStatus`]
    /// state machine. **Use only for [`Self::vacate`] and for cancellation flows** (HL7 v2 ADT^A11,
    /// ADT^A13) where the regular `Occupied → Cleaning → Available` /
    /// `Cleaning → Available` lifecycle does not apply because the event
    /// being cancelled never properly happened. Every other write path must
    /// go through [`Self::update_status`].
    pub async fn set_status_unchecked<C: Conn>(
        conn: &C,
        id: Uuid,
        new_status: BedStatus,
    ) -> Result<Bed> {
        let m = conn
            .one_as::<bed::Model>(Stmt::new(
                "SELECT * FROM beds WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("bed {id}")))?;
        let now = jiff::Timestamp::now();
        let mut am = m.patch();
        am.set("status", bed_status_to_str(new_status).to_string());
        am.set("updated_at", now);
        let updated = am.update(conn).await?;
        from_model(updated)
    }
}

// --- conversion helpers ---

pub(crate) fn bed_status_to_str(s: BedStatus) -> &'static str {
    match s {
        BedStatus::Available => "available",
        BedStatus::Occupied => "occupied",
        BedStatus::Reserved => "reserved",
        BedStatus::OutOfService => "out_of_service",
        BedStatus::Cleaning => "cleaning",
    }
}

pub(crate) fn bed_status_from_str(s: &str) -> Result<BedStatus> {
    match s {
        "available" => Ok(BedStatus::Available),
        "occupied" => Ok(BedStatus::Occupied),
        "reserved" => Ok(BedStatus::Reserved),
        "out_of_service" => Ok(BedStatus::OutOfService),
        "cleaning" => Ok(BedStatus::Cleaning),
        other => Err(Error::internal(format!("unknown bed status: {other}"))),
    }
}

fn to_row(b: &Bed) -> bed::Model {
    bed::Model {
        id: b.id,
        room_id: b.room_id,
        name: b.name.clone(),
        code: b.code.clone(),
        status: bed_status_to_str(b.status).to_string(),
        closure_pending: b.closure_pending,
        created_at: b.created_at,
        updated_at: b.updated_at,
    }
}

fn from_model(m: bed::Model) -> Result<Bed> {
    Ok(Bed {
        id: m.id,
        room_id: m.room_id,
        name: m.name,
        code: m.code,
        status: bed_status_from_str(&m.status)?,
        closure_pending: m.closure_pending,
        created_at: m.created_at,
        updated_at: m.updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bed_roundtrip_via_row() {
        let b = Bed::new(Uuid::new_v4(), "Bed 1".into(), "B1".into());
        let am = to_row(&b);
        let m = bed::Model {
            id: am.id,
            room_id: am.room_id,
            name: am.name.clone(),
            code: am.code.clone(),
            status: am.status.clone(),
            closure_pending: am.closure_pending,
            created_at: am.created_at,
            updated_at: am.updated_at,
        };
        let back = from_model(m).expect("from_model");
        assert_eq!(back.id, b.id);
        assert_eq!(back.status, BedStatus::Available);
        assert_eq!(back.name, "Bed 1");
        assert!(bed_status_from_str("floating").is_err());
    }
}
