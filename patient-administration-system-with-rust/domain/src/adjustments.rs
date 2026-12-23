//! Reasonable adjustments (NEW-6): the catalogue, what a new one must say, and its FHIR `Flag`. Recording and listing
//! need the database and live in the server's `adjustments` module, which re-exports this one.

use crate::jsonx::set as json_set;
use crate::validation::named_person;
use crate::{Error, Result};
use jiff::{Timestamp, civil::Date};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

/// The FHIR code system the adjustment codes belong to.
pub const CODE_SYSTEM: &str =
    "https://patient-administration-system.example/fhir/CodeSystem/reasonable-adjustment";
/// The FHIR code system for the categories.
pub const CATEGORY_SYSTEM: &str =
    "https://patient-administration-system.example/fhir/CodeSystem/reasonable-adjustment-category";

/// Every adjustment code: `(category, code, display)`. Adding one here is the whole change: the database
/// stores the code as text and the list is checked on the way in.
pub const CATALOGUE: [(&str, &str, &str); 20] = [
    ("communication", "easy_read", "Easy read information"),
    ("communication", "large_print", "Large print"),
    ("communication", "braille", "Braille"),
    ("communication", "audio", "Audio information"),
    ("communication", "hearing_loop", "Hearing loop"),
    // A preference only (plan section 12): the PAS holds no pain score and no pain-scale artwork.
    (
        "communication",
        "pictorial_pain_scale",
        "Prefers a pictorial or simplified pain scale",
    ),
    (
        "communication",
        "text_not_calls",
        "Contact by text, not phone calls",
    ),
    ("physical_access", "step_free", "Step-free access"),
    (
        "physical_access",
        "wheelchair_space",
        "Space for a wheelchair",
    ),
    ("physical_access", "hoist", "Hoist or transfer equipment"),
    (
        "physical_access",
        "accessible_toilet",
        "Accessible toilet close by",
    ),
    (
        "physical_access",
        "assistance_dog",
        "Assistance dog accompanies the patient",
    ),
    ("sensory_environment", "quiet_space", "Quiet space to wait"),
    ("sensory_environment", "low_lighting", "Low lighting"),
    (
        "sensory_environment",
        "no_waiting_room",
        "Avoid the waiting room",
    ),
    (
        "understanding",
        "extra_time",
        "Extra time to take things in",
    ),
    (
        "understanding",
        "carer_present",
        "A carer or supporter present",
    ),
    (
        "appointment_handling",
        "longer_appointment",
        "A longer appointment",
    ),
    (
        "appointment_handling",
        "first_or_last_slot",
        "First or last appointment of a session",
    ),
    (
        "appointment_handling",
        "same_clinician",
        "The same clinician each time",
    ),
];

/// The category and display text of a code, or `None` when it is not in the catalogue.
pub fn lookup(code: &str) -> Option<(&'static str, &'static str)> {
    CATALOGUE
        .iter()
        .find(|(_, c, _)| *c == code)
        .map(|(cat, _, display)| (*cat, *display))
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Adjustment {
    pub id: Uuid,
    pub person_id: Uuid,
    pub category: String,
    pub code: String,
    pub display: String,
    #[schema(required = true)]
    pub note: Option<String>,
    #[schema(required = true)]
    pub review_by: Option<Date>,
    pub recorded_by: String,
    pub recorded_at: Timestamp,
    #[schema(required = true)]
    pub ended_by: Option<String>,
    #[schema(required = true)]
    pub ended_at: Option<Timestamp>,
    /// When it last changed: recorded, ended, or moved to another person at a merge (TSC-6).
    pub updated_at: Timestamp,
    /// The same adjustment as a FHIR `Flag`.
    #[schema(value_type = Object)]
    pub fhir: Value,
}

/// An adjustment as a FHIR R5 `Flag`: active until ended, the code and category as codings, the note as the
/// code's text, and the period from when it was recorded.
pub fn to_flag(a: &Adjustment) -> Value {
    let mut period = json!({ "start": a.recorded_at.to_string() });
    if let Some(end) = a.ended_at {
        json_set(&mut period, "end", json!(end.to_string()));
    }
    let mut code =
        json!({ "coding": [{ "system": CODE_SYSTEM, "code": a.code, "display": a.display }] });
    if let Some(note) = &a.note {
        json_set(&mut code, "text", json!(note));
    }
    json!({
        "resourceType": "Flag",
        "id": a.id,
        "status": if a.ended_at.is_some() { "inactive" } else { "active" },
        "category": [{ "coding": [{ "system": CATEGORY_SYSTEM, "code": a.category }] }],
        "code": code,
        "subject": { "reference": format!("Patient/{}", a.person_id) },
        "period": period,
        "meta": { "lastUpdated": a.updated_at },
    })
}

/// What a caller supplies to record an adjustment.
#[derive(Debug, Clone, Copy)]
pub struct NewAdjustment<'a> {
    pub code: &'a str,
    pub note: Option<&'a str>,
    pub review_by: Option<Date>,
    pub recorded_by: &'a str,
}

/// A [`NewAdjustment`], trimmed and checked, with its category from the catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckedAdjustment<'a> {
    pub category: &'static str,
    pub code: &'a str,
    pub note: Option<&'a str>,
    pub review_by: Option<Date>,
    pub recorded_by: &'a str,
}

impl<'a> NewAdjustment<'a> {
    /// A named person, a code in the catalogue, a short note if any, and a review date that is not past at `at` (UTC).
    pub fn check(&self, at: Timestamp) -> Result<CheckedAdjustment<'a>> {
        let recorded_by = named_person(
            self.recorded_by,
            "recorded_by: the person recording the adjustment is required",
        )?;
        let code = self.code.trim();
        let Some((category, _)) = lookup(code) else {
            return Err(Error::validation(format!(
                "adjustment code {code:?} is not in the catalogue (GET /api/reasonable-adjustments/codes)"
            )));
        };
        let note = self.note.map(str::trim).filter(|n| !n.is_empty());
        if let Some(n) = note
            && (n.chars().count() > 200 || n.chars().any(char::is_control))
        {
            return Err(Error::validation(
                "note must be at most 200 characters and contain no control characters",
            ));
        }
        if let Some(d) = self.review_by
            && d < at.to_zoned_datetime(jiff::tz::TimeZone::UTC).date()
        {
            return Err(Error::validation("review_by may not be in the past"));
        }
        Ok(CheckedAdjustment {
            category,
            code,
            note,
            review_by: self.review_by,
            recorded_by,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pictorial_pain_scale_preference_is_a_communication_code() {
        assert!(CATALOGUE.contains(&(
            "communication",
            "pictorial_pain_scale",
            "Prefers a pictorial or simplified pain scale"
        )));
    }

    #[test]
    fn the_catalogue_has_unique_codes_in_known_categories() {
        let mut seen = std::collections::HashSet::new();
        for (cat, code, _) in CATALOGUE {
            assert!(seen.insert(code), "{code} is listed twice");
            assert!(
                [
                    "communication",
                    "physical_access",
                    "sensory_environment",
                    "understanding",
                    "appointment_handling"
                ]
                .contains(&cat),
                "{cat} is not a category the table accepts"
            );
        }
    }

    #[test]
    fn a_flag_is_active_until_ended_and_carries_the_code_and_subject() {
        let now = Timestamp::now();
        let mut a = Adjustment {
            id: Uuid::new_v4(),
            person_id: Uuid::new_v4(),
            category: "communication".into(),
            code: "large_print".into(),
            display: "Large print".into(),
            note: Some("N24 font".into()),
            review_by: None,
            recorded_by: "Receptionist".into(),
            recorded_at: now,
            ended_by: None,
            ended_at: None,
            updated_at: now,
            fhir: Value::Null,
        };
        let f = to_flag(&a);
        assert_eq!(f["resourceType"], "Flag");
        assert_eq!(f["meta"]["lastUpdated"], json!(now));
        assert_eq!(f["status"], "active");
        assert_eq!(f["code"]["coding"][0]["code"], "large_print");
        assert_eq!(f["code"]["text"], "N24 font");
        assert_eq!(
            f["subject"]["reference"],
            format!("Patient/{}", a.person_id)
        );
        a.ended_at = Some(now);
        assert_eq!(to_flag(&a)["status"], "inactive");
    }

    #[test]
    fn a_new_adjustment_is_trimmed_and_checked_at_each_limit() {
        let at = crate::time::utc(2030, 1, 7, 12, 0, 0);
        let today = jiff::civil::date(2030, 1, 7);
        let (n200, n201) = ("山".repeat(200), "山".repeat(201));
        let new = NewAdjustment {
            code: " large_print ",
            note: Some(" 24 point "),
            review_by: Some(today),
            recorded_by: " Bo ",
        };
        assert_eq!(
            new.check(at).unwrap(),
            CheckedAdjustment {
                category: "communication",
                code: "large_print",
                note: Some("24 point"),
                review_by: Some(today),
                recorded_by: "Bo",
            }
        );
        let blank = NewAdjustment {
            note: Some("  "),
            review_by: None,
            ..new
        };
        assert_eq!(blank.check(at).unwrap().note, None);
        assert!(
            NewAdjustment {
                note: Some(&n200),
                ..new
            }
            .check(at)
            .is_ok()
        );
        for bad in [
            NewAdjustment {
                code: "nonesuch",
                ..new
            },
            NewAdjustment {
                note: Some(&n201),
                ..new
            },
            NewAdjustment {
                note: Some("a\tb"),
                ..new
            },
            NewAdjustment {
                review_by: today.yesterday().ok(),
                ..new
            },
            NewAdjustment {
                recorded_by: " ",
                ..new
            },
        ] {
            assert!(bad.check(at).is_err(), "{bad:?}");
        }
    }
}
