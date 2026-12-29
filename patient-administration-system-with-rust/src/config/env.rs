//! The environment registry and its accessors live in the domain crate
//! (`patient_administration_system_domain::config::env`), so the business rules there read their settings the
//! same way; this module re-exports them and adds the start-up check, which needs the server's own parsers.

pub use patient_administration_system_domain::config::env::*;

use crate::{Error, Result};

/// Check every registered variable that is set, and the quiet-hours window and reminder steps, and report all
/// the problems in one error. Unset and blank are fine: they mean the default.
pub fn validate() -> Result<()> {
    let mut problems: Vec<String> = Vec::new();
    for v in VARS {
        if let Some(raw) = text(v.name)
            && let Some(why) = problem(v, &raw)
        {
            problems.push(format!("{}={raw:?} {why}", v.name));
        }
    }
    if let Err(e) = crate::noshow::Weights::from_env() {
        problems.push(e.to_string());
    }
    if let Err(e) = crate::communication::consent::QuietHours::from_env() {
        problems.push(format!("PAS_QUIET_HOURS: {e}"));
    }
    if let Some(raw) = text(crate::suspicions::profile::SETTING)
        && let Err(e) = crate::suspicions::Profile::load(&raw)
    {
        problems.push(e.to_string());
    }
    if let Err(e) = crate::api::fhir::r4::active_profile() {
        problems.push(e.to_string());
    }
    if let Err(e) = crate::communication::consent::MarketingConsentPolicy::from_env() {
        problems.push(e.to_string());
    }
    if let Some(raw) = text("PAS_TRIAGE_TARGETS")
        && let Err(e) = crate::triage::targets::Targets::from_json(&raw)
    {
        problems.push(e.to_string());
    }
    if let Err(e) = crate::calendar::WorkingCalendar::from_env() {
        problems.push(e.to_string());
    }
    if let Some(steps) = text("PAS_REMINDER_STEPS")
        && let Err(e) = crate::communication::ladder::parse_steps(&steps)
    {
        problems.push(format!("PAS_REMINDER_STEPS: {e}"));
    }
    for name in SECRETS {
        if let Err(e) = secret(name) {
            problems.push(e.to_string());
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Error::config(format!(
            "invalid environment: {}",
            problems.join("; ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_collects_every_subsystem_env_problem_in_one_error() {
        let _lock = crate::config::TEST_ENV_LOCK.blocking_lock();
        let vars = [
            ("PAS_QUIET_HOURS", "25:00-99:00"),
            (
                crate::suspicions::profile::SETTING,
                "nonexistent-profile-xyz",
            ),
            (crate::api::fhir::r4::PROFILE_ENV, "nonexistent-r4-profile"),
            (
                crate::communication::consent::MARKETING_POLICY_ENV,
                "nonexistent-marketing-policy",
            ),
            ("PAS_TRIAGE_TARGETS", "{not-json"),
            ("PAS_WORKING_DAYS", "not-a-day"),
            ("PAS_REMINDER_STEPS", "broken-step-format"),
        ];
        let saved: Vec<(&str, Option<String>)> = vars
            .iter()
            .map(|(k, _)| (*k, std::env::var(k).ok()))
            .collect();
        // SAFETY: test restores all variables before returning.
        unsafe {
            for (k, v) in &vars {
                std::env::set_var(k, v);
            }
        }
        let err = validate().unwrap_err().to_string();
        // SAFETY: restore original values.
        unsafe {
            for (k, old) in saved {
                match old {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        }
        assert!(err.contains("PAS_QUIET_HOURS"), "{err}");
        assert!(err.contains("PAS_FHIR_R4_PROFILE"), "{err}");
        assert!(err.contains("PAS_MARKETING_POLICY"), "{err}");
        assert!(err.contains("PAS_REMINDER_STEPS"), "{err}");
    }

    #[test]
    fn validate_reports_unreadable_secret_file() {
        let _lock = crate::config::TEST_ENV_LOCK.blocking_lock();
        let key = "PAS_WEBHOOK_SECRET_FILE";
        let old = std::env::var(key).ok();
        // SAFETY: test holds TEST_ENV_LOCK and restores the variable before returning.
        unsafe {
            std::env::set_var(key, "/nonexistent/pas-test-secret-file");
        }
        let err = validate().unwrap_err().to_string();
        // SAFETY: restore original value.
        unsafe {
            match old {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        assert!(err.contains("PAS_WEBHOOK_SECRET_FILE"), "{err}");
    }
}
