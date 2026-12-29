//! Triage (MTS categories): the categories and their colours, the assessment record, the interchange codes, the
//! targets and the waits arithmetic. Recording assessments and reading the queue need the database and live in
//! the server's `triage` module, which re-exports this one.

pub mod interchange;
pub mod targets;
pub mod waits;

use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::{Error, Result};

/// The triage systems whose result can be recorded (QUAL-40 finding 7; recording only, NEW-25).
pub const SYSTEMS: [&str; 5] = ["mts", "ctas", "esi", "ats", "sats"];

/// Metadata for a registered five-level triage acuity scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TriageScheme {
    /// Short identifier stored in `triage_assessments.triage_system`.
    pub id: &'static str,
    /// Human-readable scheme name used in FHIR `Observation.method.text`.
    pub name: &'static str,
    /// Code system URI for the scheme's own level codes in FHIR `Observation.valueCodeableConcept`.
    pub code_system: &'static str,
    /// Scheme level codes in the order of [`CATEGORIES`] (most urgent first).
    pub level_codes: [&'static str; 5],
}

/// Registered five-level triage acuity schemes (QUAL-40 finding 7).
pub const SCHEMES: &[TriageScheme] = &[
    TriageScheme {
        id: "mts",
        name: "Manchester Triage System",
        code_system: "urn:patient-administration-system:triage-system:mts",
        level_codes: ["1", "2", "3", "4", "5"],
    },
    TriageScheme {
        id: "ctas",
        name: "Canadian Triage and Acuity Scale",
        code_system: "urn:patient-administration-system:triage-system:ctas",
        level_codes: ["1", "2", "3", "4", "5"],
    },
    TriageScheme {
        id: "esi",
        name: "Emergency Severity Index",
        code_system: "urn:patient-administration-system:triage-system:esi",
        level_codes: ["1", "2", "3", "4", "5"],
    },
    TriageScheme {
        id: "ats",
        name: "Australasian Triage Scale",
        code_system: "urn:patient-administration-system:triage-system:ats",
        level_codes: ["1", "2", "3", "4", "5"],
    },
    TriageScheme {
        id: "sats",
        name: "South African Triage Scale",
        code_system: "urn:patient-administration-system:triage-system:sats",
        level_codes: ["red", "orange", "yellow", "green", "blue"],
    },
];

/// Look up a registered triage scheme by its `triage_system` identifier.
pub fn scheme_by_id(id: &str) -> Option<&'static TriageScheme> {
    SCHEMES.iter().find(|s| s.id == id)
}

/// The five categories, most urgent first. The colour is a display label only.
pub const CATEGORIES: [&str; 5] = [
    "immediate",
    "very_urgent",
    "urgent",
    "standard",
    "non_urgent",
];

/// The display colour for a category.
pub fn colour(category: &str) -> Option<&'static str> {
    match category {
        "immediate" => Some("red"),
        "very_urgent" => Some("orange"),
        "urgent" => Some("yellow"),
        "standard" => Some("green"),
        "non_urgent" => Some("blue"),
        _ => None,
    }
}

pub const MAX_TEXT: usize = 100;

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TriageAssessment {
    pub id: Uuid,
    pub encounter_id: Uuid,
    pub triage_system: String,
    #[schema(required = true)]
    pub system_version: Option<String>,
    pub category: String,
    #[schema(required = true)]
    pub colour: Option<&'static str>,
    #[schema(required = true)]
    pub flowchart: Option<String>,
    pub assessed_by: String,
    pub assessed_at: Timestamp,
}

/// Optional free text: trimmed, blank becomes none, bounded, no control characters.
pub fn optional_text(value: Option<&str>, field: &str) -> Result<Option<String>> {
    let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if v.chars().count() > MAX_TEXT || v.chars().any(char::is_control) {
        return Err(Error::validation(format!(
            "{field} must be at most {MAX_TEXT} characters with no control characters"
        )));
    }
    Ok(Some(v.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_category_has_a_colour_and_unknown_ones_none() {
        for c in CATEGORIES {
            assert!(colour(c).is_some(), "{c}");
        }
        assert_eq!(colour("red"), None);
    }

    #[test]
    fn optional_text_is_trimmed_bounded_and_clean() {
        assert_eq!(
            optional_text(Some("  3.8 "), "v").unwrap().as_deref(),
            Some("3.8")
        );
        assert_eq!(optional_text(Some("  "), "v").unwrap(), None);
        assert_eq!(optional_text(None, "v").unwrap(), None);
        assert!(optional_text(Some(&"é".repeat(100)), "v").is_ok());
        assert!(optional_text(Some(&"x".repeat(101)), "v").is_err());
        assert!(optional_text(Some("a\nb"), "v").is_err());
    }
}
