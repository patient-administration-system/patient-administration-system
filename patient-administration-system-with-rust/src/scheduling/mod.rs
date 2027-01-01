//! scheduling — Slot/Appointment booking service + recurring series.

pub mod series;

pub use attendance::InFacility;
pub use ihe::ProposalStatus;
pub use series::{
    CreateSeriesInput, CreateSeriesResult, PreviewResult, SeriesService, SeriesWithOccurrences,
};

use crate::db::sql::Pool;
use jiff::Timestamp;
use std::sync::Arc;
use uuid::Uuid;

use crate::db::repositories::waitlist::WaitlistRepository;
use crate::db::repositories::{
    appointment::AppointmentRepository,
    audit::{AuditLogRepository, UserContext},
    outbox::OutboxRepository,
    schedule::ScheduleRepository,
    slot::SlotRepository,
};
use crate::error::LogErr;
use crate::models::appointment::{
    Appointment, AppointmentStatus, BarrierCode, CancellationReason, CancelledBy, notice_days,
};
use crate::models::schedule::SlotStatus;
use crate::models::waitlist::WaitlistStatus;
use crate::streaming::{DomainEvent, EventPublisher};
use crate::{Error, Result};

mod attendance;
mod booking;
mod cancelling;
mod events;
pub mod ihe;
mod moving;

/// How a new booking relates to a waiting-list entry (CORE-2).
#[derive(Debug, Clone, Copy)]
pub(crate) enum EntryLink<'a> {
    /// Not from a waiting list.
    None,
    /// Not from a waiting list; the booker says what the visit is for.
    Reason(&'a str),
    /// Booking *from* this entry: it must exist, belong to the patient and be waiting.
    Explicit(Uuid),
    /// A rebook of this appointment. Its entry, series, reason and clinician go with it, but not where it was or what
    /// another system called the clinician, which were said of the old time (FND-162). Lenient: if the entry has moved
    /// on (removed, treated) the new appointment is simply not linked to a live entry.
    Moved(&'a Appointment),
}

/// What the caller knows about a cancellation (CAP-1).
#[derive(Debug, Clone, Copy)]
pub struct CancelDetails {
    pub cancelled_by: CancelledBy,
    pub barrier_code: Option<BarrierCode>,
    /// Overrides the reason derived from `cancelled_by` (used by `rescheduled`).
    pub legacy_reason: Option<CancellationReason>,
}

pub struct SchedulingService {
    db: Pool,
    publisher: Arc<dyn EventPublisher>,
    /// The transport service (CAP-15), set after construction because it needs the person client. Shared
    /// by every clone of the `Arc<SchedulingService>`, so swapping it reaches all of them.
    transport: std::sync::RwLock<Option<Arc<crate::transport::TransportService>>>,
    /// The no-show probability (CAP-12), set the same way. Only ever added support, and off unless approved.
    noshow: std::sync::RwLock<Option<Arc<crate::noshow::NoShowService>>>,
    /// The backfill offers (PILOT-8), set the same way.
    backfill: std::sync::RwLock<Option<std::sync::Weak<crate::backfill::BackfillService>>>,
}

impl SchedulingService {
    pub fn new(db: Pool, publisher: Arc<dyn EventPublisher>) -> Self {
        Self {
            db,
            publisher,
            transport: std::sync::RwLock::new(None),
            backfill: std::sync::RwLock::new(None),
            noshow: std::sync::RwLock::new(None),
        }
    }

    pub fn set_transport(&self, t: Arc<crate::transport::TransportService>) {
        *self
            .transport
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(t);
    }

    /// A clone out of the lock, so the guard is never held across an await.
    fn noshow(&self) -> Option<Arc<crate::noshow::NoShowService>> {
        self.noshow
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn set_noshow(&self, n: Arc<crate::noshow::NoShowService>) {
        *self
            .noshow
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(n);
    }

    /// Held weakly: the backfill service holds the standby service, which holds this one, so a strong
    /// reference would be a cycle that keeps the database pool (and its connections) alive for ever.
    pub fn set_backfill(&self, b: Arc<crate::backfill::BackfillService>) {
        *self
            .backfill
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::downgrade(&b));
    }

    fn backfill(&self) -> Option<Arc<crate::backfill::BackfillService>> {
        self.backfill
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
    }

    fn transport(&self) -> Option<Arc<crate::transport::TransportService>> {
        self.transport
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// After an appointment has been confirmed: request a ride if the patient is eligible and has
    /// consented (CAP-15). Best effort: the confirmation stands whatever happens.
    pub(crate) async fn after_confirmed(&self, appointment_id: Uuid) {
        if let Some(t) = self.transport()
            && let Err(e) = t.on_confirmed(appointment_id).await
        {
            tracing::warn!(target: "pas::transport", "transport request failed: {e}");
        }
    }

    // --- transaction-level building blocks -------------------------------------------------
    //
    // These run inside a caller-supplied transaction so that larger operations (rebooking, a
    // patient's reply arriving from outside) can combine them atomically. They publish nothing;
    // the caller publishes the returned events after the commit.

    // --- public operations ----------------------------------------------------------------
}

/// The snake_case wire name of a unit-variant enum.
fn enum_name<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|j| j.as_str().map(String::from))
        // RCA-DECL-1: only called on unit-variant enums, which always serialise to a string.
        .unwrap_or(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_appointment_proposed_to_booked() {
        let s = AppointmentStatus::Proposed
            .try_transition_to(AppointmentStatus::Booked)
            .unwrap();
        assert_eq!(s, AppointmentStatus::Booked);
    }

    /// The audit row's reason is built from this name, and reports group by it (CAP-6).
    #[test]
    fn test_enum_name_is_the_wire_name() {
        assert_eq!(enum_name(&SlotStatus::Free), "free");
        assert_eq!(enum_name(&AppointmentStatus::NoShow), "no_show");
    }

    #[test]
    fn test_slot_free_to_busy() {
        let s = SlotStatus::Free
            .try_transition_to(SlotStatus::Busy)
            .unwrap();
        assert_eq!(s, SlotStatus::Busy);
    }
}
