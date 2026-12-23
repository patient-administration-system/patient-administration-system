//! Patient-led rebooking (CAP-5).
//!
//! The PAS offers a patient two or three real alternative slots for one appointment and the patient picks
//! one. The rules:
//!
//! - **Only real, safe slots are offered.** Same schedule (the same clinician or room) and the same length
//!   as the appointment, free now, not before the minimum notice, within the horizon, never overlapping
//!   another appointment the patient has, not held for someone else, and with the room or clinician not busy
//!   through another schedule.
//! - **Spread, not clustered.** Three slots on one morning are not a choice. The offer prefers different
//!   days and different parts of the day, soonest first.
//! - **The offer is stored.** Choosing a slot that was not offered is refused, an offer can be used once,
//!   and it expires.
//! - **Nothing is lost on a refusal.** The old appointment is released as `rescheduled` and the new one
//!   booked in one transaction (`SchedulingService::rebook_tx`).
//! - It only ever adds a way to a better time: nothing here scores, ranks or limits a patient (NFR-11).

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Row, Stmt, Transact, Txn};
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

use crate::config::env;
use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::inbound::messages;
use crate::models::appointment::{Appointment, AppointmentStatus};
use crate::scheduling::SchedulingService;
use crate::{Error, Result};

pub use patient_administration_system_domain::rebooking::*;

pub struct RebookService {
    db: Pool,
    scheduling: Arc<SchedulingService>,
}

impl RebookService {
    pub fn new(db: Pool, scheduling: Arc<SchedulingService>) -> Self {
        Self { db, scheduling }
    }

    /// `PAS_REBOOK_HORIZON_DAYS` (default 42), how far ahead alternatives are looked for.
    fn horizon() -> Result<SignedDuration> {
        Ok(crate::time::try_days(env::int("PAS_REBOOK_HORIZON_DAYS")?)?)
    }

    /// `PAS_REBOOK_MIN_NOTICE_HOURS` (default 24): a slot sooner than this is not offered.
    fn min_notice() -> Result<SignedDuration> {
        Ok(SignedDuration::from_hours(env::int(
            "PAS_REBOOK_MIN_NOTICE_HOURS",
        )?))
    }

    /// `PAS_REBOOK_OFFER_MINUTES` (default 120): how long a patient has to choose.
    fn offer_ttl() -> Result<SignedDuration> {
        Ok(SignedDuration::from_mins(env::int(
            "PAS_REBOOK_OFFER_MINUTES",
        )?))
    }

    async fn movable(&self, appointment_id: Uuid) -> Result<Appointment> {
        let appt = AppointmentRepository::find_by_id(&self.db, appointment_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("appointment {appointment_id}")))?;
        if !matches!(
            appt.status,
            AppointmentStatus::Booked | AppointmentStatus::Proposed
        ) {
            return Err(Error::invalid_transition(format!(
                "appointment {appointment_id} is {:?}; only a booked appointment can be moved",
                appt.status
            )));
        }
        if appt.start_datetime <= Timestamp::now() {
            return Err(Error::conflict("that appointment has already started"));
        }
        Ok(appt)
    }

    async fn candidates(&self, appt: &Appointment, now: Timestamp) -> Result<Vec<OfferedSlot>> {
        let Some(slot_id) = appt.slot_id else {
            return Ok(vec![]);
        };
        let rows = self
            .db
            .all(Stmt::new("SELECT s.id, s.start_datetime, s.end_datetime FROM slots s \
                 WHERE s.schedule_id = (SELECT schedule_id FROM slots WHERE id = $1) \
                   AND s.status = 'free' AND s.capacity = 1 AND NOT s.ring_fenced AND s.id <> $1 \
                   AND s.start_datetime >= $2 AND s.start_datetime < $3 \
                   AND (s.end_datetime - s.start_datetime) = ($4::timestamptz - $5::timestamptz) \
                   AND NOT EXISTS (SELECT 1 FROM appointments a \
                         WHERE a.person_id = $6 AND a.id <> $7 AND a.deleted_at IS NULL \
                           AND a.status NOT IN ('cancelled','no_show') \
                           AND a.start_datetime < s.end_datetime AND a.end_datetime > s.start_datetime) \
                   AND NOT EXISTS (SELECT 1 FROM slot_proposals p WHERE p.slot_id = s.id \
                         AND p.status = 'held' AND p.expires_at > now() AND p.person_id <> $6) \
                   AND NOT EXISTS (SELECT 1 FROM schedules sc \
                         JOIN schedules sc2 ON sc2.owner_kind = sc.owner_kind AND sc2.owner_id = sc.owner_id \
                           AND sc2.id <> sc.id \
                         JOIN slots s2 ON s2.schedule_id = sc2.id \
                         WHERE sc.id = s.schedule_id AND s2.start_datetime < s.end_datetime \
                           AND s2.end_datetime > s.start_datetime \
                           AND (s2.status = 'busy' OR EXISTS (SELECT 1 FROM appointments b \
                                 WHERE b.slot_id = s2.id AND b.deleted_at IS NULL \
                                   AND b.status NOT IN ('cancelled','no_show')))) \
                 ORDER BY s.start_datetime LIMIT 300", // Enough to pick OFFER_SIZE from; nothing is reported.
                [
                    slot_id.into(),
                    crate::time::plus(now, Self::min_notice()?)?.into(),
                    crate::time::plus(now, Self::horizon()?)?.into(),
                    appt.end_datetime.into(),
                    appt.start_datetime.into(),
                    appt.person_id.into(),
                    appt.id.into(),
                ],
            ))
.await?;
        rows.iter()
            .map(|r| {
                Ok(OfferedSlot {
                    slot_id: r.col("id")?,
                    starts_at: r.col("start_datetime")?,
                    ends_at: r.col("end_datetime")?,
                })
            })
            .collect()
    }

    /// Two or three alternatives for one appointment. Asking again while an offer stands (and all its slots
    /// are still good) returns the same offer, so a refresh does not change the choices under the patient.
    pub async fn offer(&self, appointment_id: Uuid) -> Result<Offer> {
        let appt = self.movable(appointment_id).await?;
        let now = Timestamp::now();
        let tz = messages::timezone()?;
        let candidates = self.candidates(&appt, now).await?;
        let empty = || Offer {
            offer_id: None,
            appointment_id,
            expires_at: None,
            time_zone: crate::time::zone_name(&tz),
            options: vec![],
        };
        if candidates.is_empty() {
            return Ok(empty());
        }

        if let Some(row) = self
            .db
            .one(Stmt::new(
                "SELECT id, slot_ids, expires_at FROM rebook_offers \
                 WHERE appointment_id = $1 AND chosen_at IS NULL AND expires_at > now() \
                 ORDER BY created_at DESC LIMIT 1",
                [appointment_id.into()],
            ))
            .await?
        {
            let ids = stored_ids(&row)?;
            let still: Vec<OfferedSlot> = ids
                .iter()
                .filter_map(|id| candidates.iter().find(|c| c.slot_id == *id).cloned())
                .collect();
            if !ids.is_empty() && still.len() == ids.len() {
                return Ok(Offer {
                    offer_id: Some(row.col("id")?),
                    appointment_id,
                    expires_at: Some(row.col("expires_at")?),
                    time_zone: crate::time::zone_name(&tz),
                    options: still,
                });
            }
        }

        let options = spread(&candidates, &tz, OFFER_SIZE);
        let offer_id = Uuid::new_v4();
        let expires_at = crate::time::plus(now, Self::offer_ttl()?)?.min(appt.start_datetime);
        let ids: Vec<String> = options.iter().map(|o| o.slot_id.to_string()).collect();
        self.db
            .run(Stmt::new(
                "INSERT INTO rebook_offers (id, appointment_id, person_id, slot_ids, expires_at) \
                 VALUES ($1,$2,$3,$4,$5)",
                [
                    offer_id.into(),
                    appointment_id.into(),
                    appt.person_id.into(),
                    serde_json::json!(ids).into(),
                    expires_at.into(),
                ],
            ))
            .await?;
        Ok(Offer {
            offer_id: Some(offer_id),
            appointment_id,
            expires_at: Some(expires_at),
            time_zone: crate::time::zone_name(&tz),
            options,
        })
    }

    /// The offer standing for an appointment, if any, without making one. Used by the reply link to take
    /// the patient's choice.
    pub async fn standing_offer(&self, appointment_id: Uuid) -> Result<Option<Uuid>> {
        let row = self
            .db
            .one(Stmt::new(
                "SELECT id FROM rebook_offers WHERE appointment_id = $1 AND chosen_at IS NULL \
                 AND expires_at > now() ORDER BY created_at DESC LIMIT 1",
                [appointment_id.into()],
            ))
            .await?;
        row.map(|r| r.col("id")).transpose()
    }

    /// Take the patient's choice. Refused, changing nothing, if the offer is unknown, belongs to another
    /// appointment, was used, has expired, or does not contain the slot. Returns `(old, new)`.
    pub async fn choose(
        &self,
        appointment_id: Uuid,
        offer_id: Uuid,
        slot_id: Uuid,
        ctx: &UserContext,
    ) -> Result<(Appointment, Appointment)> {
        self.choose_if_unchanged(appointment_id, offer_id, slot_id, None, ctx)
            .await
    }

    /// [`Self::choose`] for a caller that read the appointment (OFH-1): `expected` is the `updated_at` it saw.
    /// The appointment's row is locked first; a different version is refused with `412`, changing nothing.
    /// `None` takes the lock and skips the comparison.
    pub async fn choose_if_unchanged(
        &self,
        appointment_id: Uuid,
        offer_id: Uuid,
        slot_id: Uuid,
        expected: Option<Timestamp>,
        ctx: &UserContext,
    ) -> Result<(Appointment, Appointment)> {
        let ctx = ctx.clone();
        let (old, new) = self
            .db
            .in_txn::<_, (Appointment, Appointment)>(|txn| {
                Box::pin(async move {
                    Self::choose_tx(txn, appointment_id, offer_id, slot_id, expected, &ctx).await
                })
            })
            .await?;
        self.publish_rebooked(&old, &new).await;
        Ok((old, new))
    }

    /// Take the patient's choice inside a caller-owned transaction (used by [`crate::reply_links::ReplyLinks`]
    /// so consuming a reply token and rebooking commit atomically). Call [`Self::publish_rebooked`] after commit.
    pub(crate) async fn choose_tx(
        txn: &Txn,
        appointment_id: Uuid,
        offer_id: Uuid,
        slot_id: Uuid,
        expected: Option<Timestamp>,
        ctx: &UserContext,
    ) -> Result<(Appointment, Appointment)> {
        // The patient first and then the appointment, as a reply link and a booking do (FND-62).
        let person = AppointmentRepository::find_by_id(txn, appointment_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("appointment {appointment_id}")))?
            .person_id;
        AppointmentRepository::lock_patient(txn, person).await?;
        AppointmentRepository::lock_if_current(txn, appointment_id, expected).await?;
        let row = txn
            .one(Stmt::new(
                "SELECT appointment_id, slot_ids, expires_at, chosen_at IS NOT NULL AS used \
                 FROM rebook_offers WHERE id = $1 FOR UPDATE",
                [offer_id.into()],
            ))
            .await?
            .ok_or_else(|| Error::validation("that offer does not exist"))?;
        let for_appt: Uuid = row.col("appointment_id")?;
        if for_appt != appointment_id {
            return Err(Error::validation(
                "that offer is for a different appointment",
            ));
        }
        let used: bool = row.col("used")?;
        if used {
            return Err(Error::conflict("that offer has already been used"));
        }
        let expires: Timestamp = row.col("expires_at")?;
        if expires <= Timestamp::now() {
            return Err(Error::validation("that offer has expired"));
        }
        if !stored_ids(&row)?.contains(&slot_id) {
            return Err(Error::validation(
                "that time was not one of the times offered",
            ));
        }
        let (old, new) = SchedulingService::rebook_tx(txn, appointment_id, slot_id, ctx).await?;
        txn.run(Stmt::new(
            "UPDATE rebook_offers SET chosen_slot_id = $2, chosen_at = now() WHERE id = $1",
            [offer_id.into(), slot_id.into()],
        ))
        .await?;
        AuditLogRepository::log(
            txn,
            "appointment",
            old.id,
            "rebook_offer_chosen",
            None,
            Some(serde_json::json!({
                "offer_id": offer_id, "slot_id": slot_id, "new_appointment_id": new.id,
            })),
            ctx,
        )
        .await?;
        Ok((old, new))
    }

    pub(crate) async fn publish_rebooked(&self, old: &Appointment, new: &Appointment) {
        self.scheduling.publish_cancelled(old).await;
        self.scheduling.publish_booked(new).await;
    }
}

fn stored_ids(row: &Row) -> Result<Vec<Uuid>> {
    let v: serde_json::Value = row.col("slot_ids")?;
    // Stored offer options that are not a list of ids are corrupt data: an error, not an empty list (RCA-IN-6).
    let list = v
        .as_array()
        .ok_or_else(|| Error::internal("stored offer slot ids are not a list"))?;
    list.iter()
        .map(|s| {
            s.as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| Error::internal("a stored offer slot id is not an id"))
        })
        .collect()
}
