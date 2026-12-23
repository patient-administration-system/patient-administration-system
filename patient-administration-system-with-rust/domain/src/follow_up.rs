//! Human follow-up after a missed appointment (CAP-7): what a policy must say, a task, and the outcomes a person may record.
//! Making and closing tasks need the database and live in the server's `follow_up` module, which re-exports this one.

use crate::validation::named_person;
use crate::{Error, Result};
use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

crate::string_enum! {
    /// What happened on a follow-up call.
    pub enum TaskOutcome {
        ReachedRebooked = "reached_rebooked",
        ReachedWillAttend = "reached_will_attend",
        ReachedNoLongerNeeded = "reached_no_longer_needed",
        NoAnswer = "no_answer",
        WrongNumber = "wrong_number",
        DeclinedHelp = "declined_help",
        ClinicalEscalation = "clinical_escalation",
    }
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Policy {
    pub service_type: String,
    pub approved_by: String,
    pub approved_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Task {
    pub id: Uuid,
    pub appointment_id: Uuid,
    pub person_id: Uuid,
    pub service_type: String,
    pub due_at: Timestamp,
    pub overdue: bool,
    pub appointment_start: Timestamp,
}

/// A policy names its service and the clinician who approved it. Returns both, trimmed.
pub fn check_policy<'a>(service_type: &'a str, approved_by: &'a str) -> Result<(&'a str, &'a str)> {
    let service_type = service_type.trim();
    if service_type.is_empty() || service_type.chars().count() > 200 {
        return Err(Error::validation(
            "service_type must be 1 to 200 characters",
        ));
    }
    let approved_by = named_person(
        approved_by,
        "a follow-up policy needs a named clinician's approval (approved_by)",
    )?;
    Ok((service_type, approved_by))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_policy_names_its_service_and_its_clinician() {
        assert_eq!(
            check_policy(" cardiology ", " Dr Rees ").unwrap(),
            ("cardiology", "Dr Rees")
        );
        assert!(check_policy(&"山".repeat(200), "Dr Rees").is_ok());
        for (service, by) in [
            (" ", "Dr Rees"),
            ("cardiology", " "),
            ("山".repeat(201).as_str(), "Dr Rees"),
        ] {
            assert!(check_policy(service, by).is_err(), "{service} {by}");
        }
    }
}
