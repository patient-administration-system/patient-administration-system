//! Template variants by language (CAP-9, PILOT-5).
//!
//! A *group* is every template with the same `name`; each member has a `locale`. A group may be active
//! only when it has an active variant for **every required locale** (`PAS_REQUIRED_LOCALES`, default
//! `en-001,cy-001`), so a patient is never sent a reminder in a language we have not written. The
//! reminder picks the variant for the patient's preferred language and falls back to the first required
//! locale (English) when the patient has no preference or it is a language we do not offer.

use crate::Result;
use crate::db::repositories::letter::LetterRepository;
use crate::db::sql::Conn;
use crate::models::communication::LetterTemplate;
pub use patient_administration_system_domain::communication::templates::{
    DEFAULT_REQUIRED_LOCALES, check_complete, choose, link_language, missing, primary,
    required_locales, validate_locale,
};

/// The locales of the active variants of a group, optionally treating one template as changed.
pub async fn active_locales_after<C: Conn>(
    conn: &C,
    name: &str,
    change: Option<&LetterTemplate>,
) -> Result<Vec<String>> {
    let mut rows = LetterRepository::list_active_by_name(conn, name).await?;
    if let Some(c) = change {
        rows.retain(|r| r.id != c.id);
        if c.active && c.name == name {
            rows.push(c.clone());
        }
    }
    Ok(rows.into_iter().map(|r| r.locale).collect())
}

/// What a body would cost as a text, rendered with typical values. `None` when it will not render with
/// the sample (for example it needs a variable only a caller supplies).
pub fn sample_sms(
    body_tera: &str,
    locale: &str,
) -> Option<crate::communication::sms_length::SmsLength> {
    use crate::inbound::messages::when_in;
    let at = "2026-11-03T09:30:00Z".parse::<jiff::Timestamp>().ok()?;
    let mut ctx = tera::Context::new();
    // The same shape a real send gives a template (FR-249), so a body that uses `patient.name.text` or
    // `patient.name.given_names` can be costed.
    ctx.insert(
        "patient",
        &super::names::for_templates(
            &serde_json::json!({ "name": { "given": ["Ffion"], "family": "Williams" } }),
        ),
    );
    ctx.insert(
        "appointment",
        &serde_json::json!({
            // A made-up time, rendered only to count characters, so no zone is needed.
            "when": when_in(at, locale, jiff::tz::TimeZone::UTC),
            "start": at.to_string(), "end": at.to_string(), "reason": "Knee review", "id": "00000000-0000-0000-0000-000000000000"
        }),
    );
    ctx.insert("portal_url", "https://portal.example.org/my/messages");
    let rendered = tera::Tera::one_off(body_tera, &ctx, false).ok()?;
    Some(crate::communication::sms_length::analyze(&rendered))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// QUAL-40 finding 4: the date a template is costed (and sent) with is written in the template's own
    /// language. `Tue 3 Nov 09:30` is 15 units; `Di., 3. Nov. 09:30` is 18; an Arabic date forces UCS-2.
    #[test]
    fn test_a_template_is_costed_with_a_date_in_its_own_language() {
        let units = |locale: &str| sample_sms("{{ appointment.when }}", locale).unwrap();
        assert_eq!(units("en-001").units, 15);
        assert_eq!(units("cy-001").units, 16);
        assert_eq!(units("de-de").units, 18);
        assert_eq!(units("fr-fr").units, 17);
        assert_eq!(
            units("ar-001").encoding,
            crate::communication::sms_length::Encoding::Ucs2
        );
        // A locale nobody has names for is costed with the English date it will be sent with.
        assert_eq!(units("xx-zz").units, 15);
    }

    #[test]
    fn test_a_body_that_uses_any_part_of_the_name_can_be_costed() {
        // "Ffion", "Ffion Williams", "Ffion": the sample person, in the shape a real send gives.
        assert_eq!(
            sample_sms("{{ patient.name.given }}", "en-001")
                .unwrap()
                .units,
            5
        );
        assert_eq!(
            sample_sms("{{ patient.name.text }}", "en-001")
                .unwrap()
                .units,
            14
        );
        assert_eq!(
            sample_sms("{{ patient.name.given_names[0] }}", "en-001")
                .unwrap()
                .units,
            5
        );
        assert_eq!(
            sample_sms("{{ patient.name.family }}", "en-001")
                .unwrap()
                .units,
            8
        );
    }
}
