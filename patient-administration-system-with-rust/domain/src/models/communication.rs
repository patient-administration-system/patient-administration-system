//! communication

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

crate::string_enum! {
    /// How a letter should reach its recipient.
    ///
    /// - `Print` — render and store; an external process picks up the body and
    ///   produces the physical mail. The PAS never flips status on its own;
    ///   `POST /api/letters/{id}/sent` is the manual signal.
    /// - `Email` — render and store; same manual-flip semantics as `Print`.
    /// - `Sms` — render and store. As of v0.8, when an enabled
    ///   the server's `communication::SmsProvider` is wired (`PAS_SMS_PROVIDER=log`
    ///   or a consumer-supplied provider), `CommunicationService::generate_letter`
    ///   also auto-dispatches the message to the patient's first
    ///   `ContactPoint { system: Phone }` and flips status to `Sent` on success
    ///   or `Failed` on error. When the configured provider is
    ///   the server's `communication::NoopSmsProvider` (the default), the letter
    ///   stays `Pending` — the same behavior as `Print` and `Email`.
    pub enum DeliveryChannel {
        Print = "print",
        Email = "email",
        Sms = "sms",
        /// Apple Messages for Business; recipient is the patient's phone or email.
        AppleMessages = "apple_messages",
        /// WhatsApp Business; recipient is the patient's phone number.
        WhatsApp = "whatsapp",
        /// Secure patient portal. The message is stored and is readable only after
        /// the patient signs in; nothing clinical leaves the system. Counts as
        /// delivered the moment it is stored.
        Portal = "portal",
    }
}

crate::string_enum! {
    /// A channel stored in the message opt-out table.
    ///
    /// `voice` is reserved in storage; the patient API does not accept it yet.
    pub enum OptOutChannel {
        Sms = "sms",
        WhatsApp = "whatsapp",
        AppleMessages = "apple_messages",
        Email = "email",
        Voice = "voice",
    }
}

crate::string_enum! {
    /// A kind of message a patient can refuse on its own, whatever the channel (TSC-11). Service messages
    /// about an appointment (booking, change, reminder) are not one: only the channel opt-out (STOP) governs
    /// them. `experiment` refuses the wording experiments: the patient gets the usual wording.
    pub enum OptionalKind {
        Survey = "survey",
        Experiment = "experiment",
    }
}

crate::string_enum! {
    /// What a template group is when it is not a service message (TSC-11).
    pub enum TemplateKind {
        Survey = "survey",
    }
}

impl From<TemplateKind> for OptionalKind {
    fn from(k: TemplateKind) -> Self {
        match k {
            TemplateKind::Survey => OptionalKind::Survey,
        }
    }
}

crate::string_enum! {
    /// A channel whose opt-out staff may record or lift through the patient API.
    ///
    /// `voice` is reserved in storage but is not a supported patient API channel.
    pub enum PatientOptOutChannel {
        Sms = "sms",
        WhatsApp = "whatsapp",
        AppleMessages = "apple_messages",
        Email = "email",
    }
}

impl From<PatientOptOutChannel> for OptOutChannel {
    fn from(channel: PatientOptOutChannel) -> Self {
        match channel {
            PatientOptOutChannel::Sms => Self::Sms,
            PatientOptOutChannel::WhatsApp => Self::WhatsApp,
            PatientOptOutChannel::AppleMessages => Self::AppleMessages,
            PatientOptOutChannel::Email => Self::Email,
        }
    }
}

crate::string_enum! {
    /// How the PAS learned that a patient opted out of a channel.
    pub enum OptOutSource {
        ReplyStop = "reply_stop",
        Staff = "staff",
        Portal = "portal",
    }
}

crate::string_enum! {
    pub enum LetterStatus {
        Pending = "pending",
        Sent = "sent",
        Failed = "failed",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LetterTemplate {
    pub id: Uuid,
    pub name: String,
    pub subject: String,
    pub body_tera: String,
    pub required_variables: Vec<String>,
    pub channels: Vec<DeliveryChannel>,
    pub active: bool,
    /// The language of this variant: `en-001`, `cy-001`. Templates with the same `name` are the
    /// language variants of one message (see `communication::templates`).
    #[serde(default = "default_locale")]
    #[schema(required = true)]
    pub locale: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

fn default_locale() -> String {
    "en-001".to_string()
}

impl LetterTemplate {
    pub fn new(name: String, subject: String, body_tera: String) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            name,
            subject,
            body_tera,
            required_variables: Vec::new(),
            channels: vec![DeliveryChannel::Print],
            active: true,
            locale: default_locale(),
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct GeneratedLetter {
    pub id: Uuid,
    pub template_id: Uuid,
    pub person_id: Uuid,
    pub appointment_id: Option<Uuid>,
    pub rendered_subject: String,
    pub rendered_body: String,
    pub channel: DeliveryChannel,
    pub status: LetterStatus,
    pub sent_at: Option<Timestamp>,
    /// Which language variant was used, so a patient's message can be shown in what they were sent.
    #[serde(default)]
    pub locale: Option<String>,
    /// Why this message was sent (CAP-6): `manual` (a person generated it), `reminder` or
    /// `reminder_ladder:<step>`.
    #[serde(default = "manual")]
    pub trigger: String,
    /// The record the trigger refers to, for example the appointment a reminder was for.
    #[serde(default)]
    pub trigger_ref: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

fn manual() -> String {
    "manual".into()
}

impl GeneratedLetter {
    pub fn new(
        template_id: Uuid,
        person_id: Uuid,
        channel: DeliveryChannel,
        rendered_subject: String,
        rendered_body: String,
    ) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            template_id,
            person_id,
            appointment_id: None,
            rendered_subject,
            rendered_body,
            channel,
            status: LetterStatus::Pending,
            sent_at: None,
            locale: None,
            trigger: manual(),
            trigger_ref: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn mark_sent(&mut self) {
        let now = Timestamp::now();
        self.status = LetterStatus::Sent;
        self.sent_at = Some(now);
        self.updated_at = now;
    }

    pub fn mark_failed(&mut self) {
        self.status = LetterStatus::Failed;
        self.updated_at = Timestamp::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patient_opt_out_channels_exclude_the_reserved_voice_value() {
        assert_eq!("sms".parse(), Ok(PatientOptOutChannel::Sms));
        assert!("voice".parse::<PatientOptOutChannel>().is_err());
        assert_eq!(
            OptOutChannel::from(PatientOptOutChannel::AppleMessages),
            OptOutChannel::AppleMessages
        );
    }

    fn sample_template() -> LetterTemplate {
        LetterTemplate::new(
            "appointment_reminder".into(),
            "Your appointment".into(),
            "Hello {{ patient.name }}, your appointment is on {{ appointment.date }}.".into(),
        )
    }

    fn sample_generated() -> GeneratedLetter {
        GeneratedLetter::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            DeliveryChannel::Print,
            "Your appointment".into(),
            "Hello Jane Doe, your appointment is on 2026-06-01.".into(),
        )
    }

    #[test]
    fn test_letter_template_new_defaults() {
        let t = sample_template();
        assert!(t.active);
        assert_eq!(t.channels, vec![DeliveryChannel::Print]);
        assert!(t.required_variables.is_empty());
        assert_eq!(t.name, "appointment_reminder");
        assert_eq!(t.subject, "Your appointment");
        assert_eq!(t.created_at, t.updated_at);
    }

    #[test]
    fn test_generated_letter_new_defaults() {
        let g = sample_generated();
        assert_eq!(g.status, LetterStatus::Pending);
        assert!(g.sent_at.is_none());
        assert!(g.appointment_id.is_none());
        assert_eq!(g.channel, DeliveryChannel::Print);
        assert_eq!(g.created_at, g.updated_at);
    }

    #[test]
    fn test_mark_sent_flips_status() {
        let mut g = sample_generated();
        let original_updated = g.updated_at;
        // Ensure a measurable tick on platforms with coarse clocks.
        std::thread::sleep(std::time::Duration::from_millis(1));
        g.mark_sent();
        assert_eq!(g.status, LetterStatus::Sent);
        assert!(g.sent_at.is_some());
        assert!(g.updated_at >= original_updated);
    }

    #[test]
    fn test_mark_failed_flips_status() {
        let mut g = sample_generated();
        let original_updated = g.updated_at;
        std::thread::sleep(std::time::Duration::from_millis(1));
        g.mark_failed();
        assert_eq!(g.status, LetterStatus::Failed);
        assert!(g.sent_at.is_none());
        assert!(g.updated_at >= original_updated);
    }

    #[test]
    fn test_letter_template_serde_roundtrip() {
        let mut t = sample_template();
        t.required_variables = vec!["patient.name".into(), "appointment.date".into()];
        t.channels = vec![DeliveryChannel::Print, DeliveryChannel::Email];
        let json = serde_json::to_string(&t).expect("serialize");
        let back: LetterTemplate = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.id, t.id);
        assert_eq!(back.name, t.name);
        assert_eq!(back.subject, t.subject);
        assert_eq!(back.body_tera, t.body_tera);
        assert_eq!(back.required_variables, t.required_variables);
        assert_eq!(back.channels, t.channels);
        assert_eq!(back.active, t.active);
    }

    #[test]
    fn test_generated_letter_serde_roundtrip() {
        let mut g = sample_generated();
        g.appointment_id = Some(Uuid::new_v4());
        g.mark_sent();
        let json = serde_json::to_string(&g).expect("serialize");
        let back: GeneratedLetter = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.id, g.id);
        assert_eq!(back.template_id, g.template_id);
        assert_eq!(back.person_id, g.person_id);
        assert_eq!(back.appointment_id, g.appointment_id);
        assert_eq!(back.rendered_subject, g.rendered_subject);
        assert_eq!(back.rendered_body, g.rendered_body);
        assert_eq!(back.channel, g.channel);
        assert_eq!(back.status, g.status);
        assert_eq!(back.sent_at, g.sent_at);
    }

    /// Rows and messages written before these fields existed are read as English and as sent by a person.
    #[test]
    fn a_template_with_no_locale_is_english_and_a_letter_with_no_trigger_is_manual() {
        let without = |mut value: serde_json::Value, field: &str| {
            assert!(value.as_object_mut().unwrap().remove(field).is_some());
            value
        };
        let t = without(serde_json::to_value(sample_template()).unwrap(), "locale");
        let t: LetterTemplate = serde_json::from_value(t).unwrap();
        assert_eq!(t.locale, "en-001");
        assert_eq!(sample_template().locale, "en-001");
        let g = without(serde_json::to_value(sample_generated()).unwrap(), "trigger");
        let g: GeneratedLetter = serde_json::from_value(g).unwrap();
        assert_eq!(g.trigger, "manual");
    }

    #[test]
    fn test_delivery_channel_serde_snake_case() {
        assert_eq!(
            serde_json::to_string(&DeliveryChannel::Print).unwrap(),
            "\"print\""
        );
        assert_eq!(
            serde_json::to_string(&DeliveryChannel::Email).unwrap(),
            "\"email\""
        );
        assert_eq!(
            serde_json::to_string(&DeliveryChannel::Sms).unwrap(),
            "\"sms\""
        );
    }

    #[test]
    fn test_letter_status_serde_snake_case() {
        assert_eq!(
            serde_json::to_string(&LetterStatus::Pending).unwrap(),
            "\"pending\""
        );
        assert_eq!(
            serde_json::to_string(&LetterStatus::Sent).unwrap(),
            "\"sent\""
        );
        assert_eq!(
            serde_json::to_string(&LetterStatus::Failed).unwrap(),
            "\"failed\""
        );
    }

    #[test]
    fn test_patient_opt_out_channel_maps_all_variants() {
        assert_eq!(
            OptOutChannel::from(PatientOptOutChannel::Sms),
            OptOutChannel::Sms
        );
        assert_eq!(
            OptOutChannel::from(PatientOptOutChannel::WhatsApp),
            OptOutChannel::WhatsApp
        );
        assert_eq!(
            OptOutChannel::from(PatientOptOutChannel::AppleMessages),
            OptOutChannel::AppleMessages
        );
        assert_eq!(
            OptOutChannel::from(PatientOptOutChannel::Email),
            OptOutChannel::Email
        );
    }
}
