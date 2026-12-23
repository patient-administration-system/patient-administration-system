//! Appointment proposals (NEW-10): a slot offered to one patient, and what a search may ask for. Finding, holding and booking
//! need the database and live in the server's `scheduling::ihe` module, which re-exports this one.

use crate::arith::in_range;
use crate::{Error, Result};
use jiff::Timestamp;
use uuid::Uuid;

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

impl FindQuery {
    /// A period that ends after it starts and is at most 90 days, and 1 to 50 proposals. Returns how many.
    pub fn check(&self) -> Result<i64> {
        if self.end <= self.start {
            return Err(Error::validation("end must be after start"));
        }
        if self.end.duration_since(self.start) > crate::time::days(90) {
            return Err(Error::validation("the period can be at most 90 days"));
        }
        in_range("count", self.count, 1, 50)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_is_checked_at_each_limit() {
        let second = jiff::SignedDuration::from_secs(1);
        let start = Timestamp::UNIX_EPOCH;
        let q = |end, count| FindQuery {
            patient: Uuid::nil(),
            start,
            end,
            practitioner: None,
            location: None,
            count,
        };
        let longest = start + crate::time::days(90);
        assert_eq!(q(longest, 50).check().unwrap(), 50);
        assert_eq!(q(start + second, 1).check().unwrap(), 1);
        for (end, count) in [
            (start, 1),
            (start - second, 1),
            (longest + second, 1),
            (longest, 0),
            (longest, 51),
        ] {
            assert!(q(end, count).check().is_err(), "{end} {count}");
        }
    }
}
