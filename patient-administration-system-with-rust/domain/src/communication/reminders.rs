//! What a reminder says, on which channel it goes first, and how long before the appointment.

use crate::models::communication::DeliveryChannel;
use crate::{Error, Result};
use jiff::SignedDuration;

pub mod wording;

/// Name administrators edit to change the reminder wording.
pub const REMINDER_TEMPLATE_NAME: &str = "appointment_reminder";

/// Tells a patient that another system moved their appointment (FR-265).
pub const MOVED_TEMPLATE_NAME: &str = "appointment_moved";

/// Every message the server has wording of its own for: the reminder, the two later steps of the reminder
/// ladder, the offer of a freed slot, and the notice of a move.
pub const BUILT_IN_TEMPLATE_NAMES: [&str; 5] = [
    REMINDER_TEMPLATE_NAME,
    "appointment_reminder_second",
    "appointment_reminder_final",
    "slot_offer",
    MOVED_TEMPLATE_NAME,
];

/// The wording a missing variant starts with: `(subject, body)`, by message and language. **The Welsh is
/// a first draft and needs review by a fluent speaker before any pilot.** Every message says how to reply
/// (PILOT-4) and carries the single-use link when the server has one (`reply_url`, CAP-13). No clinical
/// detail: these go over SMS and WhatsApp (NFR-13).
pub fn default_wording(name: &str, locale: &str) -> Option<(&'static str, &'static str)> {
    let lang = crate::communication::templates::primary(locale);
    match (name, lang.as_str()) {
        (REMINDER_TEMPLATE_NAME, "en") => Some((
            "Appointment reminder",
            "Hello {{ patient.name.given | default(value=\"\") }}, this is a reminder of your appointment on {{ appointment.when }}. Can't come? Tell us now so someone else can have the slot. Reply Y to confirm, N to cancel or R to change it.{% if reply_url %} Or tap: {{ reply_url }}{% endif %}",
        )),
        (REMINDER_TEMPLATE_NAME, "cy") => Some((
            "Nodyn atgoffa apwyntiad",
            "Helo {{ patient.name.given | default(value=\"\") }}, dyma nodyn i'ch atgoffa o'ch apwyntiad ar {{ appointment.when }}. Methu dod? Dywedwch wrthym nawr er mwyn i rywun arall gael y slot. Atebwch IE i gadarnhau, NA i ganslo neu NEWID i'w newid.{% if reply_url %} Neu tapiwch: {{ reply_url }}{% endif %}",
        )),
        ("slot_offer", "en") => Some((
            "An appointment has become free",
            "Hello {{ patient.name.given | default(value=\"\") }}, an appointment has become free on {{ offer.when }}. You asked to be told. It is yours if you take it in the next {{ offer.minutes }} minutes: {{ offer_url }}",
        )),
        ("slot_offer", "cy") => Some((
            "Mae apwyntiad ar gael",
            "Helo {{ patient.name.given | default(value=\"\") }}, mae apwyntiad ar gael ar {{ offer.when }}. Gofynnoch i ni roi gwybod i chi. Eich un chi yw os byddwch yn ei gymryd yn y {{ offer.minutes }} munud nesaf: {{ offer_url }}",
        )),
        ("appointment_reminder_second", "en") => Some((
            "Appointment reminder",
            "Hello {{ patient.name.given | default(value=\"\") }}, we have not heard back about your appointment on {{ appointment.when }}. Reply Y to confirm, N to cancel or R to change it.{% if reply_url %} Or tap: {{ reply_url }}{% endif %}",
        )),
        ("appointment_reminder_second", "cy") => Some((
            "Nodyn atgoffa apwyntiad",
            "Helo {{ patient.name.given | default(value=\"\") }}, nid ydym wedi clywed gennych am eich apwyntiad ar {{ appointment.when }}. Atebwch IE i gadarnhau, NA i ganslo neu NEWID i'w newid.{% if reply_url %} Neu tapiwch: {{ reply_url }}{% endif %}",
        )),
        ("appointment_reminder_final", "en") => Some((
            "Appointment tomorrow",
            "Reminder: your appointment is on {{ appointment.when }}. Reply HELP if you need to talk to us.",
        )),
        ("appointment_reminder_final", "cy") => Some((
            "Apwyntiad yfory",
            "Nodyn atgoffa: mae eich apwyntiad ar {{ appointment.when }}. Atebwch CYMORTH os oes angen siarad â ni.",
        )),
        (MOVED_TEMPLATE_NAME, "en") => Some((
            "Your appointment has moved",
            "Hello {{ patient.name.given | default(value=\"\") }}, your appointment has moved. It is now on {{ appointment.when }}. Reply Y to confirm, N to cancel or R to change it.{% if reply_url %} Or tap: {{ reply_url }}{% endif %}",
        )),
        (MOVED_TEMPLATE_NAME, "cy") => Some((
            "Mae eich apwyntiad wedi symud",
            "Helo {{ patient.name.given | default(value=\"\") }}, mae eich apwyntiad wedi symud. Mae bellach ar {{ appointment.when }}. Atebwch IE i gadarnhau, NA i ganslo neu NEWID i'w newid.{% if reply_url %} Neu tapiwch: {{ reply_url }}{% endif %}",
        )),
        _ => wording::translated(name, lang.as_str()),
    }
}

/// The template's channels with the patient's preferred one first (when the template offers it).
/// The patient's choice reorders what the template allows; it never adds a channel the template
/// does not list, and never drops one.
pub fn prefer_first(
    channels: &[DeliveryChannel],
    preferred: Option<DeliveryChannel>,
) -> Vec<DeliveryChannel> {
    let mut out = channels.to_vec();
    if let Some(p) = preferred
        && let Some(i) = out.iter().position(|c| *c == p)
    {
        let c = out.remove(i);
        out.insert(0, c);
    }
    out
}

/// Parse `PAS_REMINDER_LEAD_HOURS` (default 24).
pub fn lead_from_hours(hours: Option<&str>) -> Result<SignedDuration> {
    let h: i64 = match hours {
        None | Some("") => 24,
        Some(v) => v.parse().map_err(|_| {
            Error::validation(format!("PAS_REMINDER_LEAD_HOURS not an integer: {v}"))
        })?,
    };
    if !(1..=24 * 30).contains(&h) {
        return Err(Error::validation("PAS_REMINDER_LEAD_HOURS must be 1..=720"));
    }
    Ok(SignedDuration::from_hours(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A patient who asked for one language must not be written to in another.
    #[test]
    fn each_language_has_its_own_wording() {
        let subject = |lang: &str| wording::translated(REMINDER_TEMPLATE_NAME, lang).map(|w| w.0);
        assert_eq!(subject("it"), Some("Promemoria dell'appuntamento"));
        assert_eq!(subject("da"), Some("Påmindelse om aftale"));
        assert_eq!(subject("xx"), None);
        let all: std::collections::BTreeSet<_> = wording::languages().map(subject).collect();
        assert_eq!(all.len(), wording::languages().count(), "two are the same");
    }

    #[test]
    fn test_prefer_first_reorders_but_never_adds_or_drops() {
        use DeliveryChannel::*;
        let t = [WhatsApp, Sms, Email];
        assert_eq!(prefer_first(&t, Some(Email)), vec![Email, WhatsApp, Sms]);
        assert_eq!(prefer_first(&t, Some(WhatsApp)), vec![WhatsApp, Sms, Email]);
        assert_eq!(
            prefer_first(&t, Some(Print)),
            t.to_vec(),
            "not offered by the template: ignored"
        );
        assert_eq!(prefer_first(&t, None), t.to_vec());
    }

    #[test]
    fn test_lead_defaults_to_24_hours() {
        assert_eq!(
            lead_from_hours(None).unwrap(),
            SignedDuration::from_hours(24)
        );
        assert_eq!(
            lead_from_hours(Some("")).unwrap(),
            SignedDuration::from_hours(24)
        );
    }

    #[test]
    fn test_lead_parses_and_bounds() {
        assert_eq!(
            lead_from_hours(Some("48")).unwrap(),
            SignedDuration::from_hours(48)
        );
        // Thirty days is the most, and one hour the least.
        for hours in [1, 720] {
            assert_eq!(
                lead_from_hours(Some(&hours.to_string())).unwrap(),
                SignedDuration::from_hours(hours)
            );
        }
        assert!(lead_from_hours(Some("0")).is_err());
        assert!(lead_from_hours(Some("721")).is_err());
        assert!(lead_from_hours(Some("abc")).is_err());
    }

    /// NFR-26 (finding 6 of `governance/national-assumptions.md`): the server writes its default messages in
    /// exactly the languages the UI ships (`spec/locales.md`), so a language added to one is added to the other.
    #[test]
    fn test_the_default_messages_cover_exactly_the_languages_the_ui_ships() {
        let table = include_str!("../../../../spec/locales.md");
        let mut ui: Vec<&str> = table
            .lines()
            .filter(|l| l.starts_with("| `"))
            .flat_map(|l| l.split('|').nth(1).unwrap_or("").split(','))
            .filter_map(|code| code.trim().trim_matches('`').split('-').next())
            .filter(|lang| !lang.is_empty())
            .collect();
        ui.sort_unstable();
        ui.dedup();
        let mut server: Vec<&str> = wording::languages().chain(["en", "cy"]).collect();
        server.sort_unstable();
        server.dedup();
        assert!(
            ui.len() >= 20,
            "read too few locales from spec/locales.md: {ui:?}"
        );
        assert_eq!(
            server, ui,
            "the server's default wording and the UI's locales differ"
        );
    }

    /// NFR-13: a text can be read by anyone holding the phone, so no built-in message, in any language, uses a
    /// variable that could carry why the patient is seen (`appointment.reason`, a clinic or a clinician).
    #[test]
    fn test_no_built_in_message_uses_a_variable_that_could_carry_clinical_detail() {
        const PLAIN: [&str; 6] = [
            "patient.name.given",
            "appointment.when",
            "offer.when",
            "offer.minutes",
            "offer_url",
            "reply_url",
        ];
        let variables = |text: &str| -> Vec<String> {
            text.split("{{")
                .skip(1)
                .filter_map(|rest| rest.split("}}").next())
                .chain(
                    text.split("{%")
                        .skip(1)
                        .filter_map(|rest| rest.split("%}").next())
                        .filter(|tag| tag.trim() != "endif"),
                )
                .filter_map(|inner| inner.split('|').next())
                .map(|name| name.trim().trim_start_matches("if ").trim().to_string())
                .collect()
        };
        assert_eq!(
            variables("{{ a.b | default(value=\"\") }}{% if c %}{{ c }}{% endif %}"),
            ["a.b", "c", "c"]
        );
        let mut read = 0;
        for lang in wording::languages().chain(["en", "cy"]) {
            for name in BUILT_IN_TEMPLATE_NAMES {
                let (subject, body) = default_wording(name, lang).unwrap();
                for v in variables(subject).into_iter().chain(variables(body)) {
                    assert!(PLAIN.contains(&v.as_str()), "{name}/{lang} uses {v}");
                    read += 1;
                }
            }
        }
        assert!(read > 100, "read too few variables: {read}");
    }
}
