//! Consent records for GDPR/HIPAA compliance.
//!
//! A [`Consent`] captures one patient's authorization for a particular
//! [`ConsentType`]. Consents move through a small lifecycle ([`ConsentStatus`])
//! and may carry optional `expiry_date` and `revoked_date` markers.

use jiff::{Timestamp, civil::Date};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

crate::string_enum! {
    /// Category of consent granted by a patient.
    pub enum ConsentType {
        /// Consent for general data processing.
        DataProcessing = "data_processing",
        /// Consent for sharing data with third parties.
        DataSharing = "data_sharing",
        /// Consent for marketing communications.
        Marketing = "marketing",
        /// Consent for research use of data.
        Research = "research",
        /// Consent for emergency access to data.
        EmergencyAccess = "emergency_access",
    }
}

crate::string_enum! {
    /// Lifecycle state of a [`Consent`] record.
    pub enum ConsentStatus {
        /// Consent is active and may be relied upon.
        Active = "active",
        /// Consent was explicitly revoked by the patient.
        Revoked = "revoked",
        /// Consent has reached its `expiry_date`.
        Expired = "expired",
    }
}

/// A consent record granted by a patient.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Consent {
    /// Internal consent identifier.
    pub id: Uuid,
    /// Patient who granted (or revoked) the consent.
    pub person_id: Uuid,
    /// Category of consent.
    pub consent_type: ConsentType,
    /// Current lifecycle state.
    pub status: ConsentStatus,
    /// Date the consent was granted.
    pub granted_date: Date,
    /// Date the consent expires, if applicable.
    #[schema(required = true)]
    pub expiry_date: Option<Date>,
    /// Date the consent was revoked, if applicable.
    #[schema(required = true)]
    pub revoked_date: Option<Date>,
    /// Free-text description of the purpose for which consent applies.
    #[schema(required = true)]
    pub purpose: Option<String>,
    /// How consent was obtained (e.g., "written", "electronic", "verbal").
    #[schema(required = true)]
    pub method: Option<String>,
    /// Row creation timestamp.
    pub created_at: Timestamp,
    /// Last update timestamp.
    pub updated_at: Timestamp,
}

impl Consent {
    /// Create a new active consent record granted on `granted_date`.
    pub fn new(person_id: Uuid, consent_type: ConsentType, granted_date: Date) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            person_id,
            consent_type,
            status: ConsentStatus::Active,
            granted_date,
            expiry_date: None,
            revoked_date: None,
            purpose: None,
            method: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// Whether this consent is in force on `today`.
    ///
    /// Returns `false` if any of the following hold:
    /// - the status is not [`ConsentStatus::Active`];
    /// - the `granted_date` is in the future relative to `today`;
    /// - an `expiry_date` is set and is strictly before `today`.
    pub fn is_active(&self, today: Date) -> bool {
        if self.status != ConsentStatus::Active {
            return false;
        }
        if self.granted_date > today {
            return false;
        }
        if self.expiry_date.is_some_and(|d| d < today) {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::Date;

    fn date(y: i16, m: i8, d: i8) -> Date {
        jiff::civil::date(y, m, d)
    }

    #[test]
    fn test_consent_new_defaults() {
        let person_id = Uuid::new_v4();
        let granted = date(2026, 1, 1);
        let c = Consent::new(person_id, ConsentType::DataProcessing, granted);
        assert_eq!(c.person_id, person_id);
        assert_eq!(c.consent_type, ConsentType::DataProcessing);
        assert_eq!(c.status, ConsentStatus::Active);
        assert_eq!(c.granted_date, granted);
        assert!(c.expiry_date.is_none());
        assert!(c.revoked_date.is_none());
        assert!(c.purpose.is_none());
        assert!(c.method.is_none());
        assert_eq!(c.created_at, c.updated_at);
    }

    #[test]
    fn test_is_active_true_when_active_and_no_expiry() {
        let c = Consent::new(
            Uuid::new_v4(),
            ConsentType::DataProcessing,
            date(2026, 1, 1),
        );
        assert!(c.is_active(date(2026, 5, 20)));
    }

    #[test]
    fn test_is_active_false_when_revoked() {
        let mut c = Consent::new(Uuid::new_v4(), ConsentType::Marketing, date(2026, 1, 1));
        c.status = ConsentStatus::Revoked;
        assert!(!c.is_active(date(2026, 5, 20)));
    }

    #[test]
    fn test_is_active_false_when_expired_status() {
        let mut c = Consent::new(Uuid::new_v4(), ConsentType::Research, date(2026, 1, 1));
        c.status = ConsentStatus::Expired;
        assert!(!c.is_active(date(2026, 5, 20)));
    }

    #[test]
    fn test_is_active_false_when_expiry_date_in_past() {
        let mut c = Consent::new(Uuid::new_v4(), ConsentType::DataSharing, date(2026, 1, 1));
        c.expiry_date = Some(date(2026, 3, 1));
        assert!(!c.is_active(date(2026, 5, 20)));
    }

    #[test]
    fn test_is_active_true_when_expiry_date_is_today() {
        // The rule is `expiry_date < today` -> false. On the expiry day itself,
        // the consent is still active.
        let mut c = Consent::new(Uuid::new_v4(), ConsentType::DataSharing, date(2026, 1, 1));
        c.expiry_date = Some(date(2026, 5, 20));
        assert!(c.is_active(date(2026, 5, 20)));
    }

    #[test]
    fn a_consent_is_active_on_the_day_it_is_granted() {
        let day = date(2026, 5, 20);
        let c = Consent::new(Uuid::new_v4(), ConsentType::DataSharing, day);
        assert!(c.is_active(day));
        assert!(!c.is_active(day.yesterday().unwrap()));
    }

    #[test]
    fn test_is_active_false_when_granted_date_in_future() {
        let c = Consent::new(
            Uuid::new_v4(),
            ConsentType::DataProcessing,
            date(2026, 12, 1),
        );
        assert!(!c.is_active(date(2026, 5, 20)));
    }

    #[test]
    fn test_serde_roundtrip() {
        let mut c = Consent::new(
            Uuid::new_v4(),
            ConsentType::EmergencyAccess,
            date(2026, 1, 1),
        );
        c.expiry_date = Some(date(2027, 1, 1));
        c.purpose = Some("ED treatment".to_string());
        c.method = Some("electronic".to_string());

        let json = serde_json::to_string(&c).expect("serialize");
        let back: Consent = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.id, c.id);
        assert_eq!(back.person_id, c.person_id);
        assert_eq!(back.consent_type, c.consent_type);
        assert_eq!(back.status, c.status);
        assert_eq!(back.granted_date, c.granted_date);
        assert_eq!(back.expiry_date, c.expiry_date);
        assert_eq!(back.purpose, c.purpose);
        assert_eq!(back.method, c.method);
        // Verify snake_case rendering for enums.
        assert!(json.contains("\"consent_type\":\"emergency_access\""));
        assert!(json.contains("\"status\":\"active\""));
    }
}
