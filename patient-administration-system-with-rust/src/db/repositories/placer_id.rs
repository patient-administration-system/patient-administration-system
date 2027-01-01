//! The id another system gave an appointment it booked here by HL7 v2 (SCH-1), with who issued it (FR-259).

use uuid::Uuid;

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt};
use crate::{Error, Result};

/// The longest id and the longest issuer kept, in characters.
pub const MAX_VALUE: usize = 200;
pub const MAX_ISSUER: usize = 500;

/// An appointment id as its sender knows it. The same value from two issuers is two ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacerId {
    pub issuer: String,
    pub value: String,
}

pub struct PlacerIdRepository;

impl PlacerIdRepository {
    pub async fn find<C: Conn>(conn: &C, id: &PlacerId) -> Result<Option<Uuid>> {
        conn.one(Stmt::new(
            "SELECT appointment_id FROM appointment_placer_ids WHERE issuer = $1 AND value = $2",
            [id.issuer.clone().into(), id.value.clone().into()],
        ))
        .await?
        .map(|r| r.col("appointment_id"))
        .transpose()
    }

    /// Did another system book this appointment here, under an id of its own?
    pub async fn is_from_outside<C: Conn>(conn: &C, appointment: Uuid) -> Result<bool> {
        let n = conn
            .count(Stmt::new(
                "SELECT count(*) AS n FROM appointment_placer_ids WHERE appointment_id = $1",
                [appointment.into()],
            ))
            .await?;
        Ok(n > 0)
    }

    /// The ids of an appointment that was moved to another slot now name the one made in its place.
    pub async fn follow<C: Conn>(conn: &C, old: Uuid, new: Uuid) -> Result<()> {
        conn.run(Stmt::new(
            "UPDATE appointment_placer_ids SET appointment_id = $2 WHERE appointment_id = $1",
            [old.into(), new.into()],
        ))
        .await?;
        Ok(())
    }

    /// Keep the id for a new appointment. An id whose earlier appointment was cancelled may be used again.
    ///
    /// # Errors
    /// `Conflict` when the id already names an appointment that was not cancelled.
    pub async fn keep<C: Conn>(conn: &C, id: &PlacerId, appointment: Uuid) -> Result<()> {
        let kept = conn
            .run(Stmt::new(
                "INSERT INTO appointment_placer_ids (issuer, value, appointment_id) VALUES ($1, $2, $3) \
                 ON CONFLICT (issuer, value) DO UPDATE SET appointment_id = EXCLUDED.appointment_id, created_at = now() \
                 WHERE EXISTS (SELECT 1 FROM appointments a \
                               WHERE a.id = appointment_placer_ids.appointment_id AND a.status = 'cancelled')",
                [
                    id.issuer.clone().into(),
                    id.value.clone().into(),
                    appointment.into(),
                ],
            ))
            .await?;
        if kept.rows_affected() == 0 {
            return Err(Error::conflict("SCH-1 already names an appointment"));
        }
        Ok(())
    }
}
