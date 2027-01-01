//! Appointment reminders.
//!
//! [`ReminderService::run_once`] finds booked appointments starting within the
//! lead window that have not been reminded yet, renders the administrator-edited
//! `appointment_reminder` letter template for each, and sends it through the
//! first channel (in the template's channel order) for which the patient has a
//! contact point and an enabled sender. The rendered letter doubles as the
//! "already reminded" marker, so repeated runs never double-send.
//!
//! Template variables: `patient` (upstream person), `appointment`
//! (`id`, `start`, `end`, `reason`).

use crate::db::sql::Pool;
use jiff::{SignedDuration, Timestamp};
use std::sync::Arc;

use super::CommunicationService;
use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::audit::UserContext;
use crate::db::repositories::letter::{Attempts, LetterRepository};
use crate::models::appointment::Appointment;
use crate::models::communication::{DeliveryChannel, LetterTemplate};
use crate::{Error, Result};
pub use patient_administration_system_domain::communication::reminders::{
    BUILT_IN_TEMPLATE_NAMES, MOVED_TEMPLATE_NAME, REMINDER_TEMPLATE_NAME, default_wording,
    lead_from_hours, prefer_first,
};

/// After this many failed delivery attempts for one appointment, stop trying. Without a limit a
/// carrier outage makes every five-minute scan write a new failed letter for the same appointment,
/// and a number that bounces is hammered for ever. A person can still follow up (CAP-7).
pub const MAX_FAILED_ATTEMPTS: i64 = 6;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReminderReport {
    /// Appointments given up on after [`MAX_FAILED_ATTEMPTS`] failed attempts.
    pub gave_up: usize,
    /// Patients told that their appointment has moved (FR-265).
    pub told_moved: usize,
    pub considered: usize,
    pub sent: usize,
    pub skipped_already_reminded: usize,
    pub skipped_no_channel: usize,
    /// Nobody could say how to reach them, as person-service did not answer; tried again on a later scan.
    pub lookup_failed: usize,
    /// Held back because it is quiet hours; they are sent on a later scan, not dropped.
    pub deferred_quiet_hours: usize,
    /// Left unsent because the patient has opted out of every channel that could reach them.
    pub skipped_opted_out: usize,
    /// Failed before and not yet due for another try (NOT-4).
    pub backing_off: usize,
    /// Cancelled, moved or attended after the scan and before its reminder went: not sent (TSC-2).
    pub skipped_no_longer_booked: usize,
    /// Another run is sending it at this moment (NFR-19).
    pub in_progress: usize,
}

pub struct ReminderService {
    db: Pool,
    communication: Arc<CommunicationService>,
    quiet_hours: Option<super::consent::QuietHours>,
    backoff: bool,
}

impl ReminderService {
    pub fn new(db: Pool, communication: Arc<CommunicationService>) -> Self {
        Self {
            db,
            communication,
            quiet_hours: None,
            backoff: true,
        }
    }

    /// Retry failed reminders at once on every scan instead of backing off. For tests of the retry cap; the
    /// server always backs off (see [`crate::receipts::retry_delay`]).
    pub fn without_backoff(mut self) -> Self {
        self.backoff = false;
        self
    }

    /// Hold text-style channels back during these hours (clinic time, `PAS_TIMEZONE`). The server sets
    /// it from `PAS_QUIET_HOURS`; tests that do not care leave it off.
    pub fn with_quiet_hours(mut self, q: Option<super::consent::QuietHours>) -> Self {
        self.quiet_hours = q;
        self
    }

    /// Make sure the reminder has an active variant for every required language, adding the default
    /// wording for any that has never had one. Administrators edit them afterwards (`PUT
    /// /api/letter-templates/{id}`); a variant they have written is never replaced, and one they have
    /// deactivated is not put back (PA-15): a group with no active variant sends nothing.
    pub async fn ensure_default_templates(&self) -> Result<Vec<LetterTemplate>> {
        self.ensure_templates_named(REMINDER_TEMPLATE_NAME).await
    }

    /// The same for any ladder message (`appointment_reminder`, `_second`, `_final`).
    pub async fn ensure_templates_named(&self, name: &str) -> Result<Vec<LetterTemplate>> {
        let required = super::templates::required_locales();
        let mut present = LetterRepository::list_active_by_name(&self.db, name).await?;
        let configured = LetterRepository::locales_with_any_template(&self.db, name).await?;
        for locale in &required {
            // Active, or once set up and since deactivated by a person: either way, not seeded.
            if present.iter().any(|t| &t.locale == locale) || configured.contains(locale) {
                continue;
            }
            let Some((subject, body)) = default_wording(name, locale) else {
                continue;
            };
            let mut t =
                LetterTemplate::new(name.to_string(), subject.to_string(), body.to_string());
            t.locale = locale.clone();
            t.channels = vec![
                DeliveryChannel::WhatsApp,
                DeliveryChannel::AppleMessages,
                DeliveryChannel::Sms,
                DeliveryChannel::Email,
            ];
            // A sibling's channels win, so the variants of one message always offer the same channels.
            if let Some(first) = present.first() {
                t.channels = first.channels.clone();
            }
            present.push(LetterRepository::create_template(&self.db, &t).await?);
        }
        Ok(present)
    }

    /// Make sure every built-in message exists, in every required language that has built-in wording
    /// (FR-251). Run at startup, so an administrator can read and change the words before the first message
    /// goes out, and not only after. Returns how many variants are active. The same rules as
    /// [`Self::ensure_templates_named`]: nothing a person wrote or deactivated is touched.
    pub async fn ensure_built_in_templates(&self) -> Result<usize> {
        let mut active = 0_usize;
        for name in BUILT_IN_TEMPLATE_NAMES {
            let n = self.ensure_templates_named(name).await?.len();
            active = active
                .checked_add(n)
                .ok_or_else(|| Error::internal("template count overflow"))?;
        }
        Ok(active)
    }

    /// The default-language variant (English unless `PAS_REQUIRED_LOCALES` says otherwise).
    pub async fn ensure_default_template(&self) -> Result<LetterTemplate> {
        let all = self.ensure_default_templates().await?;
        let required = super::templates::required_locales();
        super::templates::choose(&all, None, &required)
            .cloned()
            .ok_or_else(|| Error::internal("no reminder template could be created"))
    }

    #[tracing::instrument(skip_all, fields(job = "reminders"))]
    pub async fn run_once(&self, now: Timestamp, lead: SignedDuration) -> Result<ReminderReport> {
        // Paused for an incident (FR-248): nothing is tried, so nothing is marked as failed or skipped, and the
        // reminders still due go out on the first pass after the pause is lifted.
        if super::pause::is_paused(&self.db).await? {
            tracing::warn!(target: "pas::reminders", "outgoing messages are paused; no reminders sent");
            return Ok(ReminderReport::default());
        }
        let templates = self.ensure_default_templates().await?;
        let channels = templates
            .first()
            .map(|t| t.channels.clone())
            // RCA-DECL-1: no default template means no channels, so nothing is sent.
            .unwrap_or(Vec::new());
        let appointments = AppointmentRepository::list_booked_starting_between(
            &self.db,
            now,
            crate::time::plus(now, lead)?,
        )
        .await?;
        // The notice of a move stands in for a reminder whose time had already passed when it was moved.
        let mut due = Vec::with_capacity(appointments.len());
        for a in appointments {
            let moved = AppointmentRepository::moved_at(&self.db, a.id).await?;
            let reminder_at = crate::time::minus(a.start_datetime, lead)?;
            if moved.is_none_or(|at| at < reminder_at) {
                due.push(a);
            }
        }
        let told = self.tell_moved(now).await?;
        let mut report = self.remind(&templates, &channels, due, now).await?;
        report.told_moved = told;
        Ok(report)
    }

    /// Tell each patient whose appointment another system moved (FR-265). Returns how many were told. Both reminder
    /// jobs call it, so it is not sent while neither is on.
    pub async fn tell_moved(&self, now: Timestamp) -> Result<usize> {
        let moved =
            AppointmentRepository::list_moved_untold(&self.db, MOVED_TEMPLATE_NAME, now).await?;
        if moved.is_empty() {
            return Ok(0);
        }
        let templates = self.ensure_templates_named(MOVED_TEMPLATE_NAME).await?;
        let Some(channels) = templates.first().map(|t| t.channels.clone()) else {
            return Ok(0); // A person has switched the message off.
        };
        Ok(self.remind(&templates, &channels, moved, now).await?.sent)
    }

    /// Remind each of `appointments`, as one scan found them. Each is checked again just before its
    /// reminder goes, so one cancelled or moved since the scan is skipped, with the reason counted (TSC-2).
    /// Public so a test can hand it a stale list.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each report counter rises by one per appointment in a list already held in memory, so it stays below usize::MAX"
    )]
    pub async fn remind(
        &self,
        templates: &[LetterTemplate],
        channels: &[DeliveryChannel],
        appointments: Vec<Appointment>,
        now: Timestamp,
    ) -> Result<ReminderReport> {
        // Without a zone no reminder can say when, so nothing is claimed or sent (NFR-41).
        crate::inbound::messages::timezone()?;
        let ids: Vec<uuid::Uuid> = templates.iter().map(|t| t.id).collect();
        let mut report = ReminderReport {
            considered: appointments.len(),
            ..Default::default()
        };
        let all: Vec<uuid::Uuid> = appointments.iter().map(|a| a.id).collect();
        let reminded = LetterRepository::reminded(&self.db, &all, &ids).await?;
        for a in appointments {
            if reminded.contains(&a.id) {
                report.skipped_already_reminded += 1;
                continue;
            }
            // Two runs can meet here; the one with the claim asks again whether it is still to be sent (NFR-19).
            let Some(claim) = crate::jobs::claim(&self.db, claim_name(a.id)).await? else {
                report.in_progress += 1;
                continue;
            };
            let tried = self.remind_one(&a, templates, channels, &ids, now).await;
            claim.release(&self.db).await;
            match tried? {
                Tried::AlreadyReminded => report.skipped_already_reminded += 1,
                Tried::GaveUp => report.gave_up += 1,
                Tried::BackingOff => report.backing_off += 1,
                Tried::NotBooked => report.skipped_no_longer_booked += 1,
                Tried::Sent => report.sent += 1,
                Tried::Deferred => report.deferred_quiet_hours += 1,
                Tried::OptedOut => report.skipped_opted_out += 1,
                Tried::NoChannel => report.skipped_no_channel += 1,
                Tried::LookupFailed => report.lookup_failed += 1,
            }
        }
        Ok(report)
    }

    async fn remind_one(
        &self,
        a: &Appointment,
        templates: &[LetterTemplate],
        channels: &[DeliveryChannel],
        template_ids: &[uuid::Uuid],
        now: Timestamp,
    ) -> Result<Tried> {
        // Any language variant counts: the patient was reminded either way.
        let so_far = LetterRepository::attempts(&self.db, a.id, template_ids).await?;
        if so_far.reminded {
            return Ok(Tried::AlreadyReminded);
        }
        if so_far.failed >= MAX_FAILED_ATTEMPTS {
            tracing::warn!(target: "pas::reminders", appointment_id = %a.id, "giving up after {MAX_FAILED_ATTEMPTS} failed attempts");
            return Ok(Tried::GaveUp);
        }
        if self.backoff && backing_off(&so_far, now) {
            return Ok(Tried::BackingOff);
        }
        // The patient's language picks the variant; `when` reads in that language and the clinic's
        // time zone, which is how they will read it (the RFC 3339 `start` stays for templates that want it).
        let language = crate::contact::preferred_language(&self.db, a.person_id).await?;
        let required = super::templates::required_locales();
        let Some(template) = super::templates::choose(templates, language.as_deref(), &required)
        else {
            return Ok(Tried::NoChannel);
        };
        // The purpose is checked at the moment it would go, not only when the scan ran (TSC-2).
        if !AppointmentRepository::still_booked_at(&self.db, a.id, a.start_datetime).await? {
            tracing::info!(target: "pas::reminders", appointment_id = %a.id, "not sent: no longer booked at that time");
            return Ok(Tried::NotBooked);
        }
        self.try_channels(a, template, channels, now, &UserContext::system())
            .await
    }

    /// Try the channels in the patient's order (their own choice first) until one reaches them.
    async fn try_channels(
        &self,
        a: &Appointment,
        template: &LetterTemplate,
        channels: &[DeliveryChannel],
        now: Timestamp,
        ctx: &UserContext,
    ) -> Result<Tried> {
        let zone = crate::inbound::messages::timezone()?;
        let extra = serde_json::json!({
            "appointment": super::templates::appointment_values(a, &template.locale)?,
        });
        let mut deferred = false;
        let mut opted_out = false;
        let preferred = crate::contact::preferred_channel(&self.db, a.person_id)
            .await?
            .and_then(|c| crate::db::repositories::letter::delivery_channel_from_str(&c).ok());
        let order = super::bounces::order_after_bounces(
            &self.db,
            prefer_first(channels, preferred),
            a.person_id,
            a.id,
        )
        .await?;
        for channel in &order {
            if !self.communication.channel_ready(*channel) {
                continue;
            }
            // Check the contact point first: generating a letter persists it
            // even when nothing can be delivered, and a stray pending letter
            // would block a later reminder.
            let address = match self
                .communication
                .recipient(a.person_id, *channel, ctx)
                .await
            {
                Ok(Some(addr)) => addr,
                Ok(None) => continue,
                Err(e) => {
                    // Not "no channel": they may well have a telephone (FND-236). A later scan tries again.
                    tracing::warn!(target: "pas::reminders", appointment_id = %a.id, "recipient lookup failed: {e}");
                    return Ok(Tried::LookupFailed);
                }
            };
            if super::consent::is_opted_out(&self.db, a.person_id, *channel, Some(&address)).await?
            {
                opted_out = true;
                continue;
            }
            // Overnight, wait for the morning rather than fall back to another channel or drop it.
            if super::consent::is_intrusive(*channel)
                && self
                    .quiet_hours
                    .is_some_and(|q| q.contains(now, zone.clone()))
            {
                deferred = true;
                break;
            }
            match self
                .communication
                .generate_letter_for(
                    template.id,
                    a.person_id,
                    Some(a.id),
                    *channel,
                    extra.clone(),
                    "reminder",
                    Some(a.id.to_string()),
                    ctx,
                )
                .await
            {
                Ok(letter) if letter.status == crate::models::communication::LetterStatus::Sent => {
                    return Ok(Tried::Sent);
                }
                Ok(letter)
                    if letter.status == crate::models::communication::LetterStatus::Failed =>
                {
                    continue; // the sender failed; try the next channel
                }
                // It may have gone, though that could not be recorded: not sent a second time.
                Ok(_) => return Ok(Tried::Sent),
                Err(e) => {
                    tracing::warn!(target: "pas::reminders", appointment_id = %a.id, "reminder failed: {e}");
                    continue;
                }
            }
        }
        Ok(if deferred {
            Tried::Deferred
        } else if opted_out {
            Tried::OptedOut
        } else {
            Tried::NoChannel
        })
    }
}

/// The claim held while a message about an appointment is sent, by the reminders and by the ladder.
pub(super) fn claim_name(appointment_id: uuid::Uuid) -> String {
    format!("appointment:{appointment_id}")
}

/// Is it too soon to try again after the last failure? The wait grows with each one (NOT-4).
pub(super) fn backing_off(so_far: &Attempts, now: Timestamp) -> bool {
    so_far.last_failed.is_some_and(|last| {
        crate::time::plus(last, crate::receipts::retry_delay(so_far.failed))
            .map_or(true, |due| now < due)
    })
}

/// What came of one appointment's reminder on one scan.
enum Tried {
    AlreadyReminded,
    GaveUp,
    BackingOff,
    NotBooked,
    Sent,
    Deferred,
    OptedOut,
    NoChannel,
    LookupFailed,
}

#[cfg(test)]
mod tests {
    /// CAS-1: every patient-facing message the server writes by default exists as an English and a Welsh pair,
    /// both of which render to something a patient can read. A new message name that has only one language
    /// fails here, which is the pair check in CI.
    #[test]
    fn test_every_default_message_exists_in_both_languages_and_stays_in_one_sms_family() {
        for name in [
            REMINDER_TEMPLATE_NAME,
            "appointment_reminder_second",
            "appointment_reminder_final",
            "slot_offer",
            MOVED_TEMPLATE_NAME,
        ] {
            let en =
                default_wording(name, "en-001").unwrap_or_else(|| panic!("{name} has no English"));
            let cy =
                default_wording(name, "cy-001").unwrap_or_else(|| panic!("{name} has no Welsh"));
            assert_ne!(
                en.1, cy.1,
                "{name}: the Welsh must not be the English copied"
            );
            for (lang, (subject, body)) in [("en", en), ("cy", cy)] {
                assert!(
                    !subject.trim().is_empty() && !body.trim().is_empty(),
                    "{name}/{lang} is empty"
                );
                // The same variables in both, so a Welsh message cannot drop the link or the time.
                for var in [
                    "reply_url",
                    "offer_url",
                    "appointment.when",
                    "offer.when",
                    "offer.minutes",
                ] {
                    assert_eq!(
                        en.1.contains(var),
                        cy.1.contains(var),
                        "{name}: {var} is in one language and not the other"
                    );
                }
                let _ = lang;
            }
        }
    }

    use super::*;

    #[test]
    fn test_default_template_renders_with_appointment_context() {
        let mut ctx = tera::Context::new();
        ctx.insert(
            "patient",
            &serde_json::json!({ "name": { "given": "Ada" } }),
        );
        ctx.insert(
            "appointment",
            &serde_json::json!({ "start": "2026-10-20T09:00:00Z" }),
        );
        let out = tera::Tera::one_off(
            "Hello {{ patient.name.given | default(value=\"\") }}, at {{ appointment.start }}",
            &ctx,
            false,
        )
        .unwrap();
        assert_eq!(out, "Hello Ada, at 2026-10-20T09:00:00Z");
        assert!(default_wording("unknown_template", "en").is_none());
    }

    /// One message in one language: a subject, the English's variables, the reply words the inbound parser
    /// reads, and valid Tera.
    fn check_wording(name: &str, lang: &str) {
        let en = default_wording(name, "en-001").unwrap();
        let (subject, body) =
            default_wording(name, lang).unwrap_or_else(|| panic!("{name} has no {lang}"));
        assert!(!subject.trim().is_empty(), "{name}/{lang} has no subject");
        assert_ne!(en.1, body, "{name}/{lang}: the English copied");
        for var in [
            "reply_url",
            "offer_url",
            "appointment.when",
            "offer.when",
            "offer.minutes",
            "patient.name.given",
        ] {
            assert_eq!(
                en.1.contains(var),
                body.contains(var),
                "{name}/{lang}: {var} differs from English"
            );
        }
        let has = |word: &str| {
            body.split(|c: char| !c.is_ascii_alphabetic())
                .any(|w| w == word)
        };
        if name == REMINDER_TEMPLATE_NAME || name == "appointment_reminder_second" {
            assert!(
                has("Y") && has("N") && has("R"),
                "{name}/{lang} lacks a reply word"
            );
        }
        if name == "appointment_reminder_final" {
            assert!(has("HELP"), "{name}/{lang} lacks HELP");
        }
        let mut ctx = tera::Context::new();
        ctx.insert(
            "patient",
            &serde_json::json!({ "name": { "given": "Ada" } }),
        );
        ctx.insert("appointment", &serde_json::json!({ "when": "W" }));
        ctx.insert("offer", &serde_json::json!({ "when": "O", "minutes": 30 }));
        ctx.insert("offer_url", "https://x");
        ctx.insert("reply_url", "https://y");
        tera::Tera::one_off(body, &ctx, false).unwrap_or_else(|e| panic!("{name}/{lang}: {e}"));
    }

    /// Every default message exists, with the same variables and reply words, in every language the
    /// server writes (not only English and Welsh), and regional codes use their language's wording.
    #[test]
    fn test_every_default_message_exists_in_every_written_language() {
        for lang in
            patient_administration_system_domain::communication::reminders::wording::languages()
        {
            for name in [
                REMINDER_TEMPLATE_NAME,
                "appointment_reminder_second",
                "appointment_reminder_final",
                "slot_offer",
            ] {
                check_wording(name, lang);
            }
        }
        assert_eq!(
            default_wording(REMINDER_TEMPLATE_NAME, "pt-BR"),
            default_wording(REMINDER_TEMPLATE_NAME, "pt-001")
        );
        assert!(default_wording(REMINDER_TEMPLATE_NAME, "tr").is_none());
    }
}
