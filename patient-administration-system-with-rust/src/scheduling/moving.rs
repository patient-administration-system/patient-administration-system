//! Part of [`super`]: an appointment moved in place, keeping its id, because another system knows it by that id
//! (SIU^S13, FR-265). A move made in the PAS makes a new appointment instead ([`SchedulingService::rebook_tx`]).

use super::*;
use crate::db::sql::{Conn, Stmt, Txn};
use crate::models::schedule::Slot;

impl SchedulingService {
    /// Move `old` to `[start, end)`, with its slot. The caller holds the appointment's lock and has checked the
    /// patient's other appointments. When the start changes, whatever was settled for the old time is undone: the
    /// confirmation, the round of reminders, the reply links and the interpreter. The ride is cancelled after the
    /// commit ([`Self::cancel_ride`]).
    pub(crate) async fn move_tx(
        txn: &Txn,
        old: &Appointment,
        start: Timestamp,
        end: Timestamp,
        ctx: &UserContext,
    ) -> Result<Appointment> {
        let now = Timestamp::now();
        let mut appt = old.clone();
        if let Some(slot_id) = old.slot_id {
            appt.slot_id = Some(Self::move_slot(txn, slot_id, old.person_id, start, end).await?);
        }
        appt.start_datetime = start;
        appt.end_datetime = end;
        appt.updated_at = now;
        let moved = start != old.start_datetime;
        if moved {
            appt.confirmed_at = None;
        }
        let appt = AppointmentRepository::update(txn, &appt).await?;
        if !moved {
            return Ok(appt);
        }
        for sql in [
            "UPDATE appointments SET moved_at = $2 WHERE id = $1",
            "UPDATE reminder_steps SET superseded_at = $2 WHERE appointment_id = $1 AND superseded_at IS NULL",
            // A link sent with the old time must not confirm the new one.
            "UPDATE reply_tokens SET expires_at = $2 WHERE appointment_id = $1 AND consumed_at IS NULL AND expires_at > $2",
        ] {
            txn.run(Stmt::new(sql, [appt.id.into(), now.into()]))
                .await?;
        }
        crate::interpreter::on_moved(txn, appt.id, old.start_datetime, ctx).await?;
        Ok(appt)
    }

    /// Give up slot `old_id` for one at `[start, end)` in the same clinic, and say which. A free slot at exactly
    /// that time is taken. When the clinic has nothing at that time, one is made, so nobody else can be booked with
    /// the same clinician. Anything else is refused: the clinician is busy, or the time cuts across other slots.
    async fn move_slot(
        txn: &Txn,
        old_id: Uuid,
        person_id: Uuid,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<Uuid> {
        SlotRepository::lock_for_move(txn, old_id, None, Some((start, end))).await?;
        let old = SlotRepository::select_for_update(txn, old_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("slot {old_id}")))?;
        if old.start_datetime == start && old.end_datetime == end {
            return Ok(old_id);
        }
        let mut wanted = Slot::new(old.schedule_id, start, end);
        wanted.status = SlotStatus::Busy;
        // The slots first and then the owner, the order in which a booking locks them.
        let others = SlotRepository::overlapping_for_update(txn, &wanted, old_id).await?;
        Self::check_owner_free(txn, &wanted).await?;
        for s in &others {
            if s.status != SlotStatus::Free || s.start_datetime != start || s.end_datetime != end {
                continue;
            }
            let (capacity, booked) = crate::group_sessions::places(txn, s.id).await?;
            if booked >= capacity || Self::held_for_other(txn, s.id, person_id).await? {
                continue;
            }
            if booked.checked_add(1).is_none_or(|next| next >= capacity) {
                SlotRepository::update_status(txn, s.id, SlotStatus::Busy).await?;
            }
            Self::leave_slot(txn, old_id).await?;
            return Ok(s.id);
        }
        if others.iter().any(|s| s.status != SlotStatus::Free) {
            return Err(Error::conflict(
                "the clinic is already booked or closed at the new time",
            ));
        }
        let group = crate::group_sessions::is_group(txn, old_id).await?;
        let nudged = old.start_datetime < end && start < old.end_datetime;
        if !others.is_empty() || (nudged && group) {
            return Err(Error::conflict(
                "the new time does not match a free slot in the clinic",
            ));
        }
        if nudged {
            // A few minutes either way, or a new length: the same slot, at its new time.
            let mut slot = old;
            slot.start_datetime = start;
            slot.end_datetime = end;
            slot.updated_at = Timestamp::now();
            return Ok(SlotRepository::update(txn, &slot).await?.id);
        }
        Self::leave_slot(txn, old_id).await?;
        Ok(SlotRepository::create(txn, &wanted).await?.id)
    }

    /// A patient has left a slot: say whether it can now be booked by someone else. A group session with places left
    /// was free all along (FR-183). One the clinic has closed stays closed, and one whose clinician or room is
    /// recorded as away is closed now (FR-267).
    pub(crate) async fn leave_slot(txn: &Txn, slot_id: Uuid) -> Result<bool> {
        // Locked first, so that a booking of the last place, or an absence being recorded, takes its turn.
        let slot = SlotRepository::select_for_update(txn, slot_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("slot {slot_id}")))?;
        match slot.status {
            SlotStatus::BlockedOut => return Ok(false),
            SlotStatus::Busy => {
                SlotRepository::update_status(txn, slot_id, SlotStatus::Free).await?;
            }
            SlotStatus::Free => {}
        }
        Ok(crate::absences::block_free(txn, &[slot_id]).await? == 0)
    }
}
