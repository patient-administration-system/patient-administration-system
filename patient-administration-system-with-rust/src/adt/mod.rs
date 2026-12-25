//! adt — Admission/Discharge/Transfer service
//!
//! Orchestrates the ADT state machine on top of the persistence layer. Each
//! public method runs inside a single DB transaction so that:
//!
//! - the `Bed` row is locked with `SELECT … FOR UPDATE` before being touched,
//! - the entity row(s), audit log row, and outbox event row are all written
//!   in the same transaction (transactional outbox pattern),
//! - on commit, the service performs a best-effort publish via the configured
//!   [`EventPublisher`]. The outbox row remains the durable record of the
//!   event; the publish is a fire-and-forget convenience for in-process
//!   consumers.

use crate::db::sql::Pool;
use std::sync::Arc;
use uuid::Uuid;

use crate::db::repositories::{
    admission::AdmissionRepository,
    appointment::AppointmentRepository,
    audit::{AuditLogRepository, UserContext},
    bed::BedRepository,
    encounter::EncounterRepository,
    outbox::OutboxRepository,
};
use crate::error::LogErr;
use crate::models::admission::{Admission, BedAssignment, Discharge, Transfer};
use crate::models::encounter::{Encounter, EncounterClass, EncounterStatus};
use crate::models::facility::BedStatus;
use crate::streaming::{DomainEvent, EventPublisher};
use crate::{Error, Result};

mod admission;
mod discharge;
mod leave;
mod movements;
mod reservations;

pub use reservations::{OccupancyEvent, OccupancyEventKind, ReleaseReason};

/// The combined result of a successful admission: the new encounter, the
/// admission record, and the active bed assignment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct AdmissionResult {
    pub encounter: Encounter,
    pub admission: Admission,
    pub bed_assignment: BedAssignment,
}

/// When an admission, a transfer or a discharge happened (FR-281, FR-282).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// As it is recorded.
    Now,
    /// When another system says it was. It has happened whatever its clock says, so a time that cannot be right is
    /// not used, and it is recorded as happening now.
    Told(jiff::Timestamp),
    /// When the person who enters it says it was. They can put it right, so a time that cannot be right is refused.
    Entered(jiff::Timestamp),
}

impl When {
    /// [`Self::Told`], or now when it was not said.
    pub fn told(at: Option<jiff::Timestamp>) -> Self {
        at.map_or(Self::Now, Self::Told)
    }

    /// [`Self::Entered`], or now when none was.
    pub fn entered(at: Option<jiff::Timestamp>) -> Self {
        at.map_or(Self::Now, Self::Entered)
    }
}

/// Why an admission cannot be so early. Whose stay it was is not said: it may have been another patient's.
const BEFORE_LAST_LEFT: &str =
    "is before the patient's last stay ended, or before the last patient left that bed";

/// 1900-01-01. A date field takes a year of two digits as the first century.
const EARLIEST: jiff::Timestamp = jiff::Timestamp::constant(-2_208_988_800, 0);

/// Application service for inpatient ADT (admission / discharge / transfer).
pub struct AdtService {
    db: Pool,
    publisher: Arc<dyn EventPublisher>,
}

impl AdtService {
    /// Construct an ADT service bound to a database connection and event
    /// publisher.
    pub fn new(db: Pool, publisher: Arc<dyn EventPublisher>) -> Self {
        Self { db, publisher }
    }

    /// Hold the patient, then refuse if they already have a bed (FR-262). Every route that gives a patient a bed they
    /// did not have calls this **before** it locks the bed, so two of them for one patient run one after the other.
    /// A merge of two admitted records is the one way left to two open admissions; staff then see and end one.
    pub(super) async fn hold_unadmitted_patient(
        txn: &crate::db::sql::Txn,
        person_id: Uuid,
    ) -> Result<()> {
        AppointmentRepository::lock_patient(txn, person_id).await?;
        if let Some(open) = AdmissionRepository::find_open_for_patient(txn, person_id).await? {
            return Err(Error::conflict(format!(
                "the patient is already admitted (admission {}); transfer or discharge them instead",
                open.id
            )));
        }
        Ok(())
    }

    /// Where every movement of an admission starts: [`AdmissionRepository::lock_and_bump_if_current`], then refuse
    /// unless it is the last admission of its visit (FND-133). A patient made an outpatient and admitted again keeps the
    /// visit, and an earlier admission says nothing about the bed they have now. The visit is locked, so that no
    /// admission can follow while this one moves. Gives the last bed of the visit too, active or not.
    pub(super) async fn lock_admission(
        txn: &crate::db::sql::Txn,
        admission_id: Uuid,
        expected: Option<jiff::Timestamp>,
    ) -> Result<(Admission, Option<BedAssignment>)> {
        let adm =
            AdmissionRepository::lock_and_bump_if_current(txn, admission_id, expected).await?;
        EncounterRepository::lock(txn, adm.encounter_id).await?;
        let last =
            AdmissionRepository::find_latest_bed_assignment_for_encounter(txn, adm.encounter_id)
                .await?;
        match &last {
            Some(ba) if ba.admission_id != adm.id => Err(Error::conflict(format!(
                "admission {admission_id} has ended: the patient was admitted again on this visit (admission {})",
                ba.admission_id
            ))),
            _ => Ok((adm, last)),
        }
    }

    /// When `person` last left a bed or anyone last left `bed`, which a stay follows. Not read for one that begins now.
    pub(super) async fn last_left(
        txn: &crate::db::sql::Txn,
        when: When,
        person: Uuid,
        bed: Uuid,
    ) -> Result<Option<jiff::Timestamp>> {
        match when {
            When::Now => Ok(None),
            When::Told(_) | When::Entered(_) => {
                AdmissionRepository::last_left(txn, person, bed).await
            }
        }
    }

    /// When something happened (FR-281, FR-282). It cannot be still to come, nor before `after`, which it follows;
    /// `early` says what that is, for the person who entered it.
    pub(super) fn happened_at(
        when: When,
        after: Option<jiff::Timestamp>,
        early: &str,
    ) -> Result<jiff::Timestamp> {
        let now = jiff::Timestamp::now();
        let wrong = |t: jiff::Timestamp| {
            if t > now {
                Some("is in the future")
            } else if t < EARLIEST {
                Some("is before 1900")
            } else if after.is_some_and(|a| t < a) {
                Some(early)
            } else {
                None
            }
        };
        match when {
            When::Now => Ok(now),
            When::Told(t) => Ok(if wrong(t).is_none() { t } else { now }),
            When::Entered(t) => match wrong(t) {
                None => Ok(t),
                Some(why) => Err(Error::validation(format!("the time given {why}"))),
            },
        }
    }

    /// The payload of an event about a stay in a bed. All of them name the same patient, so the outbox delivers one
    /// stay's events in order (NFR-32), and all name the encounter, which the HL7 v2 publisher needs. `bed_id` is where
    /// the patient is after the event, or was last when it ends the stay.
    pub(super) fn stay_event(
        enc: &Encounter,
        admission_id: Uuid,
        bed_id: Option<Uuid>,
    ) -> serde_json::Value {
        serde_json::json!({
            "encounter_id": enc.id,
            "person_id": enc.person_id,
            "admission_id": admission_id,
            "bed_id": bed_id,
        })
    }

    /// The encounter of an admission.
    pub(super) async fn encounter_of(
        txn: &crate::db::sql::Txn,
        adm: &Admission,
    ) -> Result<Encounter> {
        EncounterRepository::find_by_id(txn, adm.encounter_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("encounter {}", adm.encounter_id)))
    }

    /// The patient has left `bed_id`: free it for cleaning, or close it if it was waiting to close (FR-266), which is
    /// audited and announced as any other closure.
    pub(super) async fn vacate_bed(
        txn: &crate::db::sql::Txn,
        bed_id: Uuid,
        ctx: &UserContext,
    ) -> Result<()> {
        let (bed, closed) = BedRepository::vacate(txn, bed_id).await?;
        if closed {
            AuditLogRepository::log(
                txn,
                "bed",
                bed_id,
                "closed_when_vacated",
                None,
                Some(serde_json::json!({ "status": "OutOfService" })),
                ctx,
            )
            .await?;
            crate::resources::publish_bed_status(txn, &bed).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The admit() service drives the encounter through the
    /// Planned → Arrived → InProgress state machine. The pure transition
    /// logic is verified here; DB-touching behavior is covered by
    /// integration tests.
    #[test]
    fn test_encounter_admitted_status() {
        let mut enc = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
        assert_eq!(enc.status, EncounterStatus::Planned);
        enc.status = enc
            .status
            .try_transition_to(EncounterStatus::Arrived)
            .expect("planned -> arrived");
        assert_eq!(enc.status, EncounterStatus::Arrived);
        enc.status = enc
            .status
            .try_transition_to(EncounterStatus::InProgress)
            .expect("arrived -> in_progress");
        assert_eq!(enc.status, EncounterStatus::InProgress);
    }
}
