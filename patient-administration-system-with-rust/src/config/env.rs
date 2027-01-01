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
    problems.extend(misnamed_providers());
    if let Some(code) = text("PAS_DEFAULT_COUNTRY_CODE")
        && !is_country_code(code.trim())
    {
        problems.push(format!(
            "PAS_DEFAULT_COUNTRY_CODE={code:?} must be 1 to 3 digits, such as 44, with no + and no leading 0"
        ));
    }
    if let Some(filter) = text("RUST_LOG")
        && let Err(e) = tracing_subscriber::EnvFilter::try_new(&filter)
    {
        problems.push(format!("RUST_LOG={filter:?} is not a log filter: {e}"));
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

/// Each setting that names who carries a message or a ride, and the names it may have besides `none`.
const PROVIDERS: [(&str, &str); 5] = [
    ("PAS_SMS_PROVIDER", "log"),
    ("PAS_EMAIL_PROVIDER", "log"),
    ("PAS_APPLE_MESSAGES_PROVIDER", "log"),
    ("PAS_WHATSAPP_PROVIDER", "log"),
    ("PAS_TRANSPORT_PROVIDER", "demo"),
];

/// A misspelt provider would turn its channel off, and patients would not hear from it (FND-188).
fn misnamed_providers() -> Vec<String> {
    PROVIDERS
        .iter()
        .filter_map(|(name, known)| {
            let given = text(name)?;
            let said = given.trim().to_lowercase();
            (!["", "none", known].contains(&said.as_str()))
                .then(|| format!("{name}={given:?} must be {known} or none"))
        })
        .collect()
}

fn is_country_code(code: &str) -> bool {
    (1..=3).contains(&code.len())
        && code.chars().all(|c| c.is_ascii_digit())
        && !code.starts_with('0')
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
            ("PAS_NON_WORKING_DAYS", "not-a-day"),
            ("PAS_REMINDER_STEPS", "broken-step-format"),
            ("PAS_SMS_PROVIDER", "twillio"),
            ("PAS_EMAIL_PROVIDER", "smtp"),
            ("PAS_APPLE_MESSAGES_PROVIDER", "on"),
            ("PAS_WHATSAPP_PROVIDER", "true"),
            ("PAS_TRANSPORT_PROVIDER", "log"),
            ("PAS_DEFAULT_COUNTRY_CODE", "+44"),
            ("RUST_LOG", "info,=="),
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
        assert!(err.contains("PAS_NON_WORKING_DAYS"), "{err}");
        // FND-188, FND-239: each was ignored, and what it was for went without.
        for (name, _) in PROVIDERS {
            assert!(err.contains(name), "{name}: {err}");
        }
        assert!(err.contains("PAS_DEFAULT_COUNTRY_CODE"), "{err}");
        assert!(err.contains("RUST_LOG"), "{err}");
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
