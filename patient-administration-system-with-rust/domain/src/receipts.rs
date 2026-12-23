//! Delivery receipts and retries (NOT-4, CAS-9): what a carrier may report, and how long to wait after a failure. Storing
//! a receipt needs the database and lives in the server's `receipts` module, which re-exports this one.

use crate::{Error, Result};
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use uuid::Uuid;

crate::string_enum! {
    /// What a carrier said about a message, as `message_receipts.event` stores it (QUAL-28).
    pub enum ReceiptEvent {
        Delivered = "delivered",
        Bounced = "bounced",
        Replied = "replied",
    }
}

/// The carrier name a returned paper letter is recorded under (TSC-8).
pub const POST_CARRIER: &str = "post";

/// How long to wait after `failed_attempts` failed attempts before trying again: 5 minutes, then 15, an hour,
/// four hours, twelve; longer than that is "give up" (see `reminders::MAX_FAILED_ATTEMPTS`).
pub fn retry_delay(failed_attempts: i64) -> SignedDuration {
    match failed_attempts {
        i64::MIN..=0 => SignedDuration::ZERO,
        1 => SignedDuration::from_mins(5),
        2 => SignedDuration::from_mins(15),
        3 => SignedDuration::from_hours(1),
        4 => SignedDuration::from_hours(4),
        _ => SignedDuration::from_hours(12),
    }
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Receipt {
    pub letter_id: Uuid,
    pub event: ReceiptEvent,
    /// True when this receipt had been stored before and nothing changed.
    pub duplicate: bool,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ContactProblem {
    pub person_id: Uuid,
    pub bounces: i64,
    pub last_bounce_at: Timestamp,
    pub last_channel: String,
    #[schema(required = true)]
    pub last_reason: Option<String>,
}

/// One thing the carrier said about a letter or message, oldest first (`GET /api/letters/{id}/receipts`).
#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct LetterReceipt {
    pub event: ReceiptEvent,
    pub carrier: String,
    #[schema(required = true)]
    pub detail: Option<String>,
    pub occurred_at: Timestamp,
}

/// A report names its carrier and its own id, and gives a short reason code if any. Returns the two names, trimmed.
pub fn check_report<'a>(
    carrier: &'a str,
    receipt_id: &'a str,
    detail: Option<&str>,
) -> Result<(&'a str, &'a str)> {
    let (carrier, receipt_id) = (carrier.trim(), receipt_id.trim());
    if carrier.is_empty() || receipt_id.is_empty() || receipt_id.chars().count() > 200 {
        return Err(Error::validation(
            "carrier and a receipt_id of at most 200 characters are required",
        ));
    }
    if detail.is_some_and(|d| d.chars().count() > 200 || d.chars().any(char::is_control)) {
        return Err(Error::validation(
            "detail is a short reason code of at most 200 characters",
        ));
    }
    Ok((carrier, receipt_id))
}

/// The note a person leaves when they settle a contact problem.
pub fn check_note(note: Option<&str>) -> Result<()> {
    if note.is_some_and(|n| n.chars().count() > 200) {
        return Err(Error::validation("note must be at most 200 characters"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_retry_delay_grows_and_levels_off() {
        let secs: Vec<i64> = (0..=7).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(secs, vec![0, 300, 900, 3600, 14400, 43200, 43200, 43200]);
        assert!(
            secs.windows(2).all(|w| w[0] <= w[1]),
            "never shorter than before"
        );
    }

    #[test]
    fn a_report_is_checked_at_each_limit() {
        let (n200, n201) = ("山".repeat(200), "山".repeat(201));
        assert_eq!(
            check_report(" notify ", " r-1 ", None).unwrap(),
            ("notify", "r-1")
        );
        assert!(check_report("notify", &n200, Some(&n200)).is_ok());
        for (carrier, id, detail) in [
            (" ", "r-1", None),
            ("notify", " ", None),
            ("notify", n201.as_str(), None),
            ("notify", "r-1", Some(n201.as_str())),
            ("notify", "r-1", Some("no\tuser")),
        ] {
            assert!(
                check_report(carrier, id, detail).is_err(),
                "{id} {detail:?}"
            );
        }
        assert!(check_note(None).is_ok());
        assert!(check_note(Some(&n200)).is_ok());
        assert!(check_note(Some(&n201)).is_err());
    }
}
