//! Part of [`super`]: the service behind the IHE ITI Scheduling operations `$find`, `$hold` and `$book`
//! (NEW-10).
//!
//! A proposal is a free slot offered to one patient. `$find` records proposals in time order and nothing
//! else (no score, no reordering: NFR-11). `$hold` keeps a proposal's slot for `PAS_HOLD_MINUTES`: another
//! patient's booking of that slot, through any route, is refused while the hold runs, and `$find` leaves a
//! held slot out. `$book` books the slot through `SchedulingService::book_inner`, the code behind
//! `POST /api/slots/{id}/book`, so the owner clash, patient overlap, group-session and interpreter rules
//! are the same. Holds are checked against the database clock when a booking is made, and against the
//! caller's `now` when one is made or listed, so a test passes real times.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Row, Stmt, Transact, Txn};
use jiff::SignedDuration;
use patient_administration_system_domain::arith::in_range;

use super::*;

/// How long a proposal from `$find` stays valid before it is held or booked.
const PROPOSAL_MINUTES: i64 = 60;

crate::string_enum! {
    /// Where a slot proposal stands, as `slot_proposals.status` stores it (QUAL-28).
    pub enum ProposalStatus {
        Proposed = "proposed",
        Held = "held",
        Booked = "booked",
    }
}

/// A slot proposed to a patient, held for them, or booked.
#[derive(Debug, Clone)]
pub struct Proposal {
    pub id: Uuid,
    pub slot_id: Uuid,
    pub person_id: Uuid,
    pub start: Timestamp,
    pub end: Timestamp,
    pub status: ProposalStatus,
    pub expires_at: Timestamp,
    pub appointment_id: Option<Uuid>,
    /// The owner of the slot's schedule: `practitioner`, `room`, `bed` or `equipment`.
    pub owner_kind: String,
    pub owner_id: Uuid,
    /// The window the `$find` asked for; `None` for a proposal made before it was kept.
    pub requested: Option<(Timestamp, Timestamp)>,
}

/// What `$find` asks for.
#[derive(Debug, Clone)]
pub struct FindQuery {
    pub patient: Uuid,
    pub start: Timestamp,
    pub end: Timestamp,
    pub practitioner: Option<Uuid>,
    /// A room or bed, as `Location/<id>`.
    pub location: Option<Uuid>,
    pub count: i64,
}

const PROPOSAL_SQL: &str = "SELECT p.id, p.slot_id, p.person_id, p.status, p.expires_at, p.appointment_id, \
        s.start_datetime, s.end_datetime, sc.owner_kind, sc.owner_id, p.requested_start, p.requested_end \
     FROM slot_proposals p JOIN slots s ON s.id = p.slot_id JOIN schedules sc ON sc.id = s.schedule_id";

fn proposal_of(r: &Row) -> Result<Proposal> {
    Ok(Proposal {
        id: r.col("id")?,
        slot_id: r.col("slot_id")?,
        person_id: r.col("person_id")?,
        start: r.col("start_datetime")?,
        end: r.col("end_datetime")?,
        status: r.col::<String>("status")?.parse()?,
        expires_at: r.col("expires_at")?,
        appointment_id: r.col("appointment_id")?,
        owner_kind: r.col("owner_kind")?,
        owner_id: r.col("owner_id")?,
        requested: match (
            r.col::<Option<Timestamp>>("requested_start")?,
            r.col::<Option<Timestamp>>("requested_end")?,
        ) {
            (Some(a), Some(b)) => Some((a, b)),
            _ => None,
        },
    })
}

fn gone() -> Error {
    Error::not_found("that appointment is no longer available")
}

impl SchedulingService {
    /// Free one-to-one slots in the window that the patient can take, earliest first, each recorded as a
    /// proposal. Slots held for someone else and slots that overlap the patient's own appointments are left
    /// out; the owner clash is checked again at `$hold` and `$book`.
    pub async fn find_proposals(
        &self,
        q: &FindQuery,
        now: Timestamp,
        ctx: &UserContext,
    ) -> Result<Vec<Proposal>> {
        if q.end <= q.start {
            return Err(Error::validation("end must be after start"));
        }
        if q.end.duration_since(q.start) > crate::time::days(90) {
            return Err(Error::validation("the period can be at most 90 days"));
        }
        let count = in_range("count", q.count, 1, 50)?;
        let from = q.start.max(now);
        let txn = self.db.begin_txn().await?;
        let rows = txn
            .all(Stmt::new("SELECT s.id AS slot_id FROM slots s JOIN schedules sc ON sc.id = s.schedule_id \
                 WHERE s.status = 'free' AND sc.active AND s.capacity = 1 AND NOT s.ring_fenced \
                   AND s.start_datetime >= $1 AND s.start_datetime < $2 \
                   AND ($3::uuid IS NULL OR (sc.owner_kind = 'practitioner' AND sc.owner_id = $3)) \
                   AND ($4::uuid IS NULL OR (sc.owner_kind IN ('room','bed') AND sc.owner_id = $4)) \
                   AND NOT EXISTS (SELECT 1 FROM appointments a WHERE a.person_id = $5 \
                         AND a.deleted_at IS NULL AND a.status NOT IN ('cancelled','no_show') \
                         AND a.start_datetime < s.end_datetime AND a.end_datetime > s.start_datetime) \
                   AND NOT EXISTS (SELECT 1 FROM slot_proposals h WHERE h.slot_id = s.id \
                         AND h.status = 'held' AND h.expires_at > $6) \
                 ORDER BY s.start_datetime, s.id LIMIT $7",
                [
                    from.into(),
                    q.end.into(),
                    q.practitioner.into(),
                    q.location.into(),
                    q.patient.into(),
                    now.into(),
                    count.into(),
                ],
            ))
.await?;
        let mut ids = Vec::with_capacity(rows.len());
        for r in &rows {
            let slot_id: Uuid = r.col("slot_id")?;
            let id = Uuid::new_v4();
            txn.run(Stmt::new("INSERT INTO slot_proposals (id, slot_id, person_id, status, expires_at, requested_start, requested_end) \
                 VALUES ($1, $2, $3, 'proposed', $4, $5, $6)",
                [
                    id.into(),
                    slot_id.into(),
                    q.patient.into(),
                    crate::time::plus(now, SignedDuration::from_mins(PROPOSAL_MINUTES))?.into(),
                    q.start.into(),
                    q.end.into(),
                ],
            ))
.await?;
            ids.push(id);
        }
        if !ids.is_empty() {
            AuditLogRepository::log(
                &txn,
                "slot_proposal",
                q.patient,
                "find",
                None,
                Some(serde_json::json!({ "proposals": ids, "start": q.start, "end": q.end })),
                ctx,
            )
            .await?;
        }
        txn.commit().await.map_err(Error::Database)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.proposal(id).await?);
        }
        Ok(out)
    }

    /// One proposal with its slot times and owner.
    pub async fn proposal(&self, id: Uuid) -> Result<Proposal> {
        let row = self
            .db
            .one(Stmt::new(
                format!("{PROPOSAL_SQL} WHERE p.id = $1"),
                [id.into()],
            ))
            .await?
            .ok_or_else(gone)?;
        proposal_of(&row)
    }

    /// Keep the proposal's slot for `ttl`. A hold already running on this proposal is returned as it is.
    /// Refused as no longer available when the proposal has lapsed, the slot is taken or held for someone
    /// else, or the room, clinician or equipment is busy at that time.
    pub async fn hold_proposal(
        &self,
        id: Uuid,
        now: Timestamp,
        ttl: SignedDuration,
        ctx: &UserContext,
    ) -> Result<Proposal> {
        let ctx = ctx.clone();
        self.db
            .in_txn::<_, ()>(|txn| {
                Box::pin(async move {
                    let p = Self::lock_proposal(txn, id).await?;
                    let slot_id: Uuid = p.col("slot_id")?;
                    let person_id: Uuid = p.col("person_id")?;
                    let status: ProposalStatus = p.col::<String>("status")?.parse()?;
                    let expires_at: Timestamp = p.col("expires_at")?;
                    match status {
                        ProposalStatus::Booked => return Err(gone()),
                        ProposalStatus::Held if expires_at > now => return Ok(()),
                        ProposalStatus::Proposed if expires_at <= now => return Err(gone()),
                        _ => {}
                    }
                    let slot = SlotRepository::select_for_update(txn, slot_id)
                        .await?
                        .ok_or_else(gone)?;
                    if slot.status != SlotStatus::Free {
                        return Err(gone());
                    }
                    let other = txn
                        .one(Stmt::new(
                            "SELECT 1 AS ok FROM slot_proposals WHERE slot_id = $1 AND id <> $2 \
                               AND status = 'held' AND expires_at > $3 LIMIT 1",
                            [slot_id.into(), id.into(), now.into()],
                        ))
                        .await?;
                    if other.is_some() {
                        return Err(gone());
                    }
                    Self::check_owner_free(txn, &slot).await?;
                    let overlapping = AppointmentRepository::find_overlapping_for_patient(
                        txn,
                        person_id,
                        slot.start_datetime,
                        slot.end_datetime,
                    )
                    .await?;
                    if !overlapping.is_empty() {
                        return Err(Error::conflict(
                            "patient already has an overlapping appointment",
                        ));
                    }
                    let until = crate::time::plus(now, ttl)?;
                    txn.run(Stmt::new(
                        "UPDATE slot_proposals SET status = 'held', held_at = $2, expires_at = $3 \
                         WHERE id = $1",
                        [id.into(), now.into(), until.into()],
                    ))
                    .await?;
                    AuditLogRepository::log(
                        txn,
                        "slot_proposal",
                        id,
                        "hold",
                        None,
                        Some(serde_json::json!({
                            "slot_id": slot_id, "person_id": person_id, "until": until,
                        })),
                        &ctx,
                    )
                    .await?;
                    Ok(())
                })
            })
            .await?;
        self.proposal(id).await
    }

    /// The proposal, locked after its patient and its slot, the order in which a booking takes them (FND-101). Neither
    /// ever changes on a proposal, except that a merge gives it another patient.
    async fn lock_proposal(txn: &Txn, id: Uuid) -> Result<Row> {
        let p = txn
            .one(Stmt::new(
                "SELECT slot_id, person_id FROM slot_proposals WHERE id = $1",
                [id.into()],
            ))
            .await?
            .ok_or_else(gone)?;
        AppointmentRepository::lock_patient(txn, p.col("person_id")?).await?;
        SlotRepository::select_for_update(txn, p.col("slot_id")?)
            .await?
            .ok_or_else(gone)?;
        txn.one(Stmt::new(
            "SELECT slot_id, person_id, status, expires_at FROM slot_proposals WHERE id = $1 FOR UPDATE",
            [id.into()],
        ))
        .await?
        .ok_or_else(gone)
    }

    /// Book the proposal's slot for its patient, with the rules of `POST /api/slots/{id}/book`. A lapsed
    /// proposal is refused; a hold that has run out does not stop the booking while the slot is still free.
    pub async fn book_proposal(
        &self,
        id: Uuid,
        now: Timestamp,
        ctx: &UserContext,
    ) -> Result<(Proposal, Appointment)> {
        let ctx = ctx.clone();
        let appt = self
            .db
            .in_txn::<_, Appointment>(|txn| {
                Box::pin(async move {
                    let p = Self::lock_proposal(txn, id).await?;
                    let slot_id: Uuid = p.col("slot_id")?;
                    let person_id: Uuid = p.col("person_id")?;
                    let status: ProposalStatus = p.col::<String>("status")?.parse()?;
                    let expires_at: Timestamp = p.col("expires_at")?;
                    match status {
                        ProposalStatus::Booked => {
                            return Err(Error::conflict("that appointment is already booked"));
                        }
                        ProposalStatus::Proposed if expires_at <= now => return Err(gone()),
                        _ => {}
                    }
                    let appt = Self::book_inner(txn, slot_id, person_id, EntryLink::None, &ctx).await?;
                    txn.run(Stmt::new("UPDATE slot_proposals SET status = 'booked', appointment_id = $2 WHERE id = $1",
                        [id.into(), appt.id.into()],
                    ))
.await?;
                    Ok(appt)
                })
            })
.await?;
        self.publish_booked(&appt).await;
        Ok((self.proposal(id).await?, appt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn find_proposals_validates_window_order_and_90_day_limit() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = SchedulingService::new(
            pool,
            std::sync::Arc::new(crate::streaming::InMemoryEventPublisher::new()),
        );
        let now = crate::time::utc(2026, 6, 1, 9, 0, 0);
        let q_rev = FindQuery {
            patient: Uuid::new_v4(),
            start: now,
            end: now,
            practitioner: None,
            location: None,
            count: 5,
        };
        assert!(matches!(
            svc.find_proposals(&q_rev, now, &UserContext::system())
                .await,
            Err(Error::Validation(_))
        ));
        let q_long = FindQuery {
            end: crate::time::plus(now, crate::time::days(91)).expect("end"),
            ..q_rev
        };
        assert!(matches!(
            svc.find_proposals(&q_long, now, &UserContext::system())
                .await,
            Err(Error::Validation(_))
        ));
        // Exactly 90 days is allowed: it gets as far as the (closed) database.
        let q_90 = FindQuery {
            end: crate::time::plus(now, crate::time::days(90)).expect("end"),
            ..q_long
        };
        assert!(matches!(
            svc.find_proposals(&q_90, now, &UserContext::system()).await,
            Err(Error::Database(_))
        ));
    }
}
