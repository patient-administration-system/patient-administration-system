//! Support flags that can only add help (CAP-10, NFR-11): the kinds, the outcomes, and the reason code. Raising and
//! resolving a flag need the database and live in the server's `support` module, which re-exports this one.

use crate::{Error, Result};
use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

crate::string_enum! {
    /// What kind of support a flag asks for.
    pub enum SupportKind {
        NeedsSupportCall = "needs_support_call",
        NavigatorReferral = "navigator_referral",
    }
}
crate::string_enum! {
    /// What happened when a person acted on a support flag.
    pub enum SupportOutcome {
        Helped = "helped",
        NoAnswer = "no_answer",
        DeclinedHelp = "declined_help",
        NotNeeded = "not_needed",
    }
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct SupportFlag {
    pub id: Uuid,
    pub person_id: Uuid,
    #[schema(required = true)]
    pub appointment_id: Option<Uuid>,
    pub kind: SupportKind,
    #[schema(required = true)]
    pub reason_code: Option<String>,
    pub created_by: String,
    pub created_at: Timestamp,
}

/// A reason is a short snake_case code (1 to 60 characters of `a`-`z` and `_`), never free text, so a flag
/// cannot carry clinical detail (NFR-11).
pub fn check_reason_code(reason_code: Option<&str>) -> Result<()> {
    match reason_code {
        Some(r)
            if r.is_empty()
                || r.len() > 60
                || !r.chars().all(|c| c.is_ascii_lowercase() || c == '_') =>
        {
            Err(Error::validation(
                "reason_code is a short snake_case code, not free text",
            ))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod reason_code_tests {
    use super::check_reason_code;

    #[test]
    fn test_a_reason_is_optional_and_a_short_snake_case_code() {
        assert!(check_reason_code(None).is_ok());
        assert!(check_reason_code(Some("anxiety")).is_ok());
        assert!(check_reason_code(Some("needs_a_quiet_room")).is_ok());
        assert!(
            check_reason_code(Some(&"a".repeat(60))).is_ok(),
            "60 is the longest"
        );
    }

    /// Each refusal on its own (QUAL-18: the weekly mutants turned `||` into `&&` and moved the 60).
    #[test]
    fn test_an_empty_long_or_free_text_reason_is_refused() {
        assert!(check_reason_code(Some("")).is_err(), "empty");
        assert!(
            check_reason_code(Some(&"a".repeat(61))).is_err(),
            "61 characters"
        );
        assert!(check_reason_code(Some("Low mood")).is_err(), "free text");
        assert!(check_reason_code(Some("anxiety2")).is_err(), "a digit");
    }
}
