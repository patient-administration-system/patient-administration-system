//! A clinician's or a room's absence (TSC-10): what one is, and the window it may cover. Blocking slots and listing the
//! appointments it touches need the database and live in the server's `absences` module, which re-exports this one.

use crate::{Error, Result};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

crate::string_enum! {
    /// Whose absence it is, as `staff_absences.owner_kind` (and `schedules.owner_kind`) store it.
    pub enum AbsentKind {
        Practitioner = "practitioner",
        Room = "room",
    }
}

/// The longest absence one record may cover.
pub const MAX_DAYS: i64 = 366;

/// An absence to record.
#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct NewAbsence {
    #[schema(value_type = String)]
    pub owner_kind: AbsentKind,
    pub owner_id: Uuid,
    #[serde(deserialize_with = "crate::entry_time::required")]
    pub starts_at: Timestamp,
    #[serde(deserialize_with = "crate::entry_time::required")]
    pub ends_at: Timestamp,
}

/// One absence, as the API sends it, with what it did.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
pub struct Absence {
    pub id: Uuid,
    #[schema(value_type = String)]
    pub owner_kind: AbsentKind,
    pub owner_id: Uuid,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub recorded_by: String,
    pub recorded_at: Timestamp,
    #[schema(required = true)]
    pub withdrawn_at: Option<Timestamp>,
    /// The free slots it blocked.
    pub blocked_slots: Vec<Uuid>,
    /// The booked appointments it touched when it was recorded; each is a work item to rebook.
    pub appointments: Vec<Uuid>,
}

/// Check a window: it ends after it starts, and covers at most [`MAX_DAYS`].
pub fn check_window(starts_at: Timestamp, ends_at: Timestamp) -> Result<()> {
    if ends_at <= starts_at {
        return Err(Error::validation("an absence ends after it starts"));
    }
    if ends_at.duration_since(starts_at) > SignedDuration::from_hours(MAX_DAYS * 24) {
        return Err(Error::validation(format!(
            "an absence covers at most {MAX_DAYS} days; record a longer one in parts"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_ends_after_it_starts_and_covers_at_most_a_year() {
        let t = Timestamp::UNIX_EPOCH;
        assert!(check_window(t, t).is_err());
        assert!(check_window(t + SignedDuration::from_hours(1), t).is_err());
        assert!(check_window(t, t + SignedDuration::from_hours(MAX_DAYS * 24)).is_ok());
        assert!(check_window(t, t + SignedDuration::from_hours(MAX_DAYS * 24 + 1)).is_err());
    }
}
