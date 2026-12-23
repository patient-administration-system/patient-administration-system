//! Record holds and retention dispositions (OFH-3, FR-254): what they are and what they must say. Placing, releasing and
//! deciding need the database and live in the server's `retention` module, which re-exports this one.

use crate::{Error, Result};
use jiff::Timestamp;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The longest reason that is kept.
pub const MAX_REASON_CHARS: usize = 500;

crate::string_enum! {
    /// A class of records in the retention schedule that a person can decide about. The audit log is not one: it is
    /// append-only (NFR-46).
    pub enum RecordClass {
        Record = "record",
        Billing = "billing",
        Message = "message",
    }
}

crate::string_enum! {
    /// What was decided.
    pub enum Decision {
        Keep = "keep",
        Dispose = "dispose",
    }
}

/// A hold on one patient's records. Live until `released_at` is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RecordHold {
    pub id: Uuid,
    pub person_id: Uuid,
    pub reason: String,
    pub placed_by: String,
    #[schema(value_type = String, format = DateTime)]
    pub placed_at: Timestamp,
    #[schema(required = true)]
    pub released_by: Option<String>,
    #[schema(required = true, value_type = Option<String>, format = DateTime)]
    pub released_at: Option<Timestamp>,
    #[schema(required = true)]
    pub release_reason: Option<String>,
}

/// A decision about one class of a patient's records, as it was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Disposition {
    pub id: Uuid,
    pub person_id: Uuid,
    pub record_class: RecordClass,
    pub decision: Decision,
    /// The decision covers records up to and including this date.
    #[schema(value_type = String, format = Date)]
    pub cutoff: Date,
    pub reason: String,
    pub decided_by: String,
    #[schema(value_type = String, format = DateTime)]
    pub decided_at: Timestamp,
}

/// What a person decides.
#[derive(Debug, Clone)]
pub struct NewDisposition {
    pub record_class: RecordClass,
    pub decision: Decision,
    pub cutoff: Date,
    pub reason: String,
}

/// A reason, trimmed: 1 to [`MAX_REASON_CHARS`] characters.
pub fn reason_of(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_REASON_CHARS {
        return Err(Error::validation(format!(
            "reason must be 1 to {MAX_REASON_CHARS} characters"
        )));
    }
    Ok(text.to_string())
}

/// A decision covers records up to a date that is not after today (UTC).
pub fn check_cutoff(cutoff: Date, now: Timestamp) -> Result<()> {
    if cutoff > now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date() {
        return Err(Error::validation("cutoff may not be in the future"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_is_trimmed_and_checked_at_each_limit() {
        assert_eq!(reason_of("  inquiry ").unwrap(), "inquiry");
        assert!(reason_of(&"é".repeat(MAX_REASON_CHARS)).is_ok());
        for bad in ["", " \n ", &"x".repeat(MAX_REASON_CHARS + 1)] {
            let e = reason_of(bad).unwrap_err().to_string();
            assert!(e.contains("1 to 500 characters"), "{e}");
        }
    }

    #[test]
    fn a_decision_reaches_today_and_no_further() {
        let now = crate::time::utc(2030, 1, 7, 23, 59, 0);
        let today = jiff::civil::date(2030, 1, 7);
        assert!(check_cutoff(today, now).is_ok());
        assert!(check_cutoff(today.tomorrow().unwrap(), now).is_err());
    }
}
