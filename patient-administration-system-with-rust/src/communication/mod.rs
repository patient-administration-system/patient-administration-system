//! communication — Letter template rendering, persistence, and SMS dispatch.
//!
//! `generate_letter` renders over the upstream `PersonClient`. The renderer:
//!
//! 1. Fetches the upstream `Person` (the demographic snapshot) via
//!    [`PersonClient::get`] using the inbound caller's
//!    `UserContext`, so the upstream's audit log records who initiated
//!    the letter.
//! 2. Binds the Person JSON shape as the Tera context variable named
//!    `patient` (keeping the v0.43.0 template variable name so existing
//!    `{{ patient.name.family }}` templates continue to work). Any
//!    `extra_context` map merges on top.
//! 3. Renders subject + body with strict missing-variable detection.
//! 4. Persists the [`GeneratedLetter`], writes audit + outbox in one
//!    DB transaction.
//! 5. If the channel is SMS and a real provider is wired, looks up the
//!    person's first `telecom` entry with `system == "phone"` from the
//!    upstream JSON, dispatches via [`SmsProvider::send`], and flips
//!    status accordingly.

pub mod bounces;
pub mod consent;
pub mod ladder;
pub mod names;
pub mod pause;
pub mod reminders;
pub mod sender;
pub mod sms;
pub use patient_administration_system_domain::communication::{contact_points, postal, sms_length};
pub mod templates;
pub mod whatsapp;

pub use sender::{LogMessageSender, MessageSender, SmsSender};
pub use sms::{LogSmsProvider, NoopSmsProvider, SmsProvider};

use crate::db::sql::{Pool, Transact};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::repositories::letter::LetterRepository;
use crate::db::repositories::outbox::OutboxRepository;
use crate::error::LogErr;
use crate::models::communication::{DeliveryChannel, GeneratedLetter, LetterStatus};
use crate::streaming::{DomainEvent, EventPublisher};
use crate::upstream::{PersonClient, UserContext as UpstreamUserContext};
use crate::{Error, Result};

pub struct CommunicationService {
    db: Pool,
    publisher: Arc<dyn EventPublisher>,
    sms_provider: Arc<dyn SmsProvider>,
    senders: HashMap<DeliveryChannel, Arc<dyn MessageSender>>,
    portal_base_url: Option<String>,
    /// Upstream identity client. `None` makes every `generate_letter` return `Error::Upstream`; the
    /// renderer needs the upstream client to fetch demographic JSON.
    /// `main.rs` injects the client at startup.
    person_client: Option<Arc<dyn PersonClient>>,
    /// When automatic texts are held back, and the clock that says so (NFR-15). `main.rs` sets it.
    quiet_hours: Option<(consent::QuietHours, crate::clock::SharedClock)>,
}

/// The trigger of a message that a person chose to send. Every other trigger is automatic.
pub const MANUAL: &str = "manual";

impl CommunicationService {
    pub fn new(db: Pool, publisher: Arc<dyn EventPublisher>) -> Self {
        Self {
            db,
            publisher,
            sms_provider: Arc::new(NoopSmsProvider),
            senders: HashMap::new(),
            portal_base_url: None,
            person_client: None,
            quiet_hours: None,
        }
    }

    /// A copy of this service with the same configuration: database, publisher, SMS provider,
    /// every sender, the portal address and the person client. Builders start from this so that
    /// changing one thing can never drop another.
    pub fn derive(&self) -> CommunicationService {
        CommunicationService {
            db: self.db.clone(),
            publisher: self.publisher.clone(),
            sms_provider: self.sms_provider.clone(),
            senders: self.senders.clone(),
            portal_base_url: self.portal_base_url.clone(),
            person_client: self.person_client.clone(),
            quiet_hours: self.quiet_hours.clone(),
        }
    }

    /// Refuse automatic texts in these hours of the clinic's day (NFR-15).
    pub fn with_quiet_hours(
        mut self,
        hours: Option<consent::QuietHours>,
        clock: crate::clock::SharedClock,
    ) -> Self {
        self.quiet_hours = hours.map(|h| (h, clock));
        self
    }

    /// Is nothing automatic to go out on `channel` just now: messages are paused, or it is quiet hours? A refusal is
    /// then not about the patient, and the message is still due.
    pub async fn held_now(&self, channel: DeliveryChannel) -> Result<bool> {
        Ok(self.is_quiet(channel)? || pause::is_paused(&self.db).await?)
    }

    fn is_quiet(&self, channel: DeliveryChannel) -> Result<bool> {
        match &self.quiet_hours {
            Some((hours, clock)) if consent::is_intrusive(channel) => {
                Ok(hours.contains(clock.now(), crate::inbound::messages::timezone()?))
            }
            _ => Ok(false),
        }
    }

    /// Public address of the patient portal (no trailing slash), e.g.
    /// `https://pas.example.org`. Exposed to templates as `portal_url`.
    pub fn with_portal_base_url(mut self, url: impl Into<String>) -> Self {
        self.portal_base_url = Some(url.into().trim_end_matches('/').to_string());
        self
    }

    pub fn portal_base_url(&self) -> Option<&str> {
        self.portal_base_url.as_deref()
    }

    /// Wire a sender for Email, AppleMessages or WhatsApp. SMS keeps using
    /// [`Self::with_sms_provider`].
    pub fn with_sender(mut self, channel: DeliveryChannel, sender: Arc<dyn MessageSender>) -> Self {
        self.senders.insert(channel, sender);
        self
    }

    pub fn with_sms_provider(mut self, provider: Arc<dyn SmsProvider>) -> Self {
        self.sms_provider = provider.clone();
        self.senders
            .insert(DeliveryChannel::Sms, Arc::new(SmsSender(provider)));
        self
    }

    pub fn with_person_client(mut self, client: Arc<dyn PersonClient>) -> Self {
        self.person_client = Some(client);
        self
    }

    /// Read-only accessor for the current SMS provider — `AppState`
    /// uses it when rebuilding the service with a new PersonClient
    /// to carry over whatever SMS provider was previously installed.
    /// The address `channel` would deliver to for `person_id`, or `None` when
    /// the person has no suitable contact point. Lets callers skip a channel
    /// before any letter is persisted.
    pub async fn recipient(
        &self,
        person_id: Uuid,
        channel: DeliveryChannel,
        ctx: &UserContext,
    ) -> Result<Option<String>> {
        let person_client = self
            .person_client
            .as_ref()
            .ok_or_else(|| Error::upstream("CommunicationService not wired with a PersonClient"))?;
        let upstream_ctx = UpstreamUserContext {
            user_id: ctx.user_id.clone(),
            user_ip: ctx.user_ip.clone(),
            user_agent: ctx.user_agent.clone(),
        };
        let person = person_client.get(person_id, &upstream_ctx).await?;
        let value = patient_administration_system_domain::jsonx::snapshot(&person);
        self.resolve_recipient(channel, person_id, &value).await
    }

    /// Where a message on `channel` should go. For phone-based channels a *verified, recent* profile
    /// mobile wins over the upstream record, because that is the number the patient confirmed;
    /// anything less falls back to upstream, so an unproven number never receives a message.
    async fn resolve_recipient(
        &self,
        channel: DeliveryChannel,
        person_id: Uuid,
        upstream_person: &serde_json::Value,
    ) -> Result<Option<String>> {
        if matches!(
            channel,
            DeliveryChannel::Sms | DeliveryChannel::WhatsApp | DeliveryChannel::AppleMessages
        ) && let Some(mobile) = crate::contact::trusted_mobile(&self.db, person_id).await?
        {
            return Ok(Some(mobile));
        }
        Ok(recipient_for(channel, upstream_person))
    }

    /// True when a sender is wired for `channel` and reports itself enabled.
    pub fn channel_ready(&self, channel: DeliveryChannel) -> bool {
        self.senders.get(&channel).is_some_and(|s| s.is_enabled())
    }

    pub fn sms_provider_arc(&self) -> Arc<dyn SmsProvider> {
        self.sms_provider.clone()
    }

    /// Render a template for a person snapshot: build the Tera context, check the required variables, render
    /// the subject and body. Pure: it stores and sends nothing. `patient` is the historical variable name;
    /// templates that used `{{ patient.name.family }}` keep working because the upstream Person JSON shape
    /// preserves `name.family`.
    fn render_template(
        &self,
        template: &crate::models::communication::LetterTemplate,
        person_value: &serde_json::Value,
        extra_context: &serde_json::Value,
    ) -> Result<(String, String)> {
        let mut tctx = tera::Context::new();
        // One shape for the name, whatever the upstream sent (FR-249).
        tctx.insert("patient", &names::for_templates(person_value));
        // A link to the secure portal, for messages that must not carry the detail themselves
        // ("You have a new message: {{ portal_url }}").
        if let Some(base) = &self.portal_base_url {
            tctx.insert("portal_url", &format!("{base}/my/messages"));
        }
        if let serde_json::Value::Object(map) = extra_context {
            for (k, v) in map {
                tctx.insert(k.clone(), v);
            }
        }
        // Strict missing-variable check.
        for var in &template.required_variables {
            if tctx.get(var).is_none() {
                return Err(Error::validation(format!(
                    "missing required template variable: {var}"
                )));
            }
        }
        let body = tera::Tera::one_off(&template.body_tera, &tctx, false)
            .map_err(|e| Error::render(format!("body: {e}")))?;
        let subject = tera::Tera::one_off(&template.subject, &tctx, false)
            .map_err(|e| Error::render(format!("subject: {e}")))?;
        Ok((subject, body))
    }

    /// Show a letter as it would be sent, without storing, sending, or counting as a contact (CORE-5). It
    /// fetches the person snapshot like a real send and renders the same way; it does not check opt-outs
    /// (nothing is sent) and writes nothing, not even an audit row. A missing variable is reported.
    pub async fn preview_letter(
        &self,
        template_id: Uuid,
        person_id: Uuid,
        extra_context: serde_json::Value,
        ctx: &UserContext,
    ) -> Result<(String, String, String)> {
        let person_client = self
            .person_client
            .as_ref()
            .ok_or_else(|| Error::upstream("CommunicationService not wired with a PersonClient"))?;
        let upstream_ctx = UpstreamUserContext {
            user_id: ctx.user_id.clone(),
            user_ip: ctx.user_ip.clone(),
            user_agent: ctx.user_agent.clone(),
        };
        let person = person_client.get(person_id, &upstream_ctx).await?;
        let template = LetterRepository::find_template_by_id(&self.db, template_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("letter template {template_id}")))?;
        let person_value =
            serde_json::to_value(&person).unwrap_or(serde_json::Value::Object(Default::default()));
        let (subject, body) = self.render_template(&template, &person_value, &extra_context)?;
        Ok((subject, body, template.locale))
    }

    /// Render a letter template against the upstream person snapshot,
    /// persist the result, fire audit + outbox, and (for SMS channels)
    /// dispatch via the configured provider.
    pub async fn generate_letter(
        &self,
        template_id: Uuid,
        person_id: Uuid,
        appointment_id: Option<Uuid>,
        channel: DeliveryChannel,
        extra_context: serde_json::Value,
        ctx: &UserContext,
    ) -> Result<GeneratedLetter> {
        // Everything the PAS sends is a service message. One that says it is marketing is checked against
        // the configured marketing-consent policy (`PAS_MARKETING_POLICY`, default `explicit_opt_in`;
        // DTAC-7, FR-121, QUAL-40 finding 11, `governance/messaging-rules.md`).
        if extra_context.get("purpose").and_then(|p| p.as_str()) == Some("marketing") {
            crate::privacy::consent::require_marketing_allowed(&self.db, person_id, channel)
                .await?;
        }
        self.generate_letter_for(
            template_id,
            person_id,
            appointment_id,
            channel,
            extra_context,
            MANUAL,
            None,
            ctx,
        )
        .await
    }

    /// [`Self::generate_letter`] that records why the message is being sent (CAP-6): a short `trigger`
    /// such as `reminder_ladder:main`, and the record it refers to.
    #[expect(
        clippy::too_many_arguments,
        reason = "the letter's parts as the callers hold them; a struct would only rename them"
    )]
    pub async fn generate_letter_for(
        &self,
        template_id: Uuid,
        person_id: Uuid,
        appointment_id: Option<Uuid>,
        channel: DeliveryChannel,
        extra_context: serde_json::Value,
        trigger: &str,
        trigger_ref: Option<String>,
        ctx: &UserContext,
    ) -> Result<GeneratedLetter> {
        // An automatic text waits for the morning, whichever job sends it; one a person chose to send goes (NFR-15).
        if trigger != MANUAL && self.is_quiet(channel)? {
            return Err(Error::conflict(
                "an automatic message is not sent in quiet hours",
            ));
        }
        let person_client = self.person_client.as_ref().ok_or_else(|| {
            Error::upstream(
                "CommunicationService not wired with a PersonClient; \
                 set PERSON_SERVICE_URL in main.rs",
            )
        })?;

        // 1. Fetch upstream person (proxies inbound user context so the
        //    upstream audit credits the original caller).
        let upstream_ctx = UpstreamUserContext {
            user_id: ctx.user_id.clone(),
            user_ip: ctx.user_ip.clone(),
            user_agent: ctx.user_agent.clone(),
        };
        let person = person_client.get(person_id, &upstream_ctx).await?;

        // 1a to 1c. May this message be sent to this person on this channel at all? Every send passes here.
        let person_json = patient_administration_system_domain::jsonx::snapshot(&person);
        let checked = self
            .check_may_send(channel, person_id, template_id, &person_json)
            .await?;

        // 2. Load template.
        let template = LetterRepository::find_template_by_id(&self.db, template_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("letter template {template_id}")))?;

        // 3. to 5. Render (the same code a preview uses, so a preview shows exactly what would be sent).
        let person_value =
            serde_json::to_value(&person).unwrap_or(serde_json::Value::Object(Default::default()));
        let (rendered_subject, rendered_body) =
            self.render_template(&template, &person_value, &extra_context)?;

        let mut letter = GeneratedLetter::new(
            template_id,
            person_id,
            channel,
            rendered_subject,
            rendered_body,
        );
        letter.appointment_id = appointment_id;
        letter.locale = Some(template.locale.clone());
        letter.trigger = trigger.to_string();
        letter.trigger_ref = trigger_ref;

        // 6. Persist + audit + outbox in one DB tx.
        let persisted = self
            .persist_letter(letter, template_id, person_id, ctx)
            .await?;

        // 7. Deliver: the portal at once, a text-style channel through its carrier when one is switched on.
        let letter = self.deliver(persisted, checked, &person_value, ctx).await?;

        let _ = LetterStatus::Pending;
        Ok(letter)
    }

    /// The refusals every message must pass before anything is written: nothing but print while messages are
    /// paused (FR-248); a letter-only patient is never sent
    /// a text, WhatsApp, email or portal message (CAS-10); an opt-out is honoured (PILOT-7); WhatsApp needs
    /// the patient's opt-in and an approved template (CAP-13); a refused kind of message (a survey) is not sent
    /// (TSC-11). No caller can skip this.
    async fn check_may_send(
        &self,
        channel: DeliveryChannel,
        person_id: Uuid,
        template_id: Uuid,
        person_json: &serde_json::Value,
    ) -> Result<Option<String>> {
        // 1. While messages are paused for an incident nothing is sent but a printed letter, which a person
        //    posts by hand (FR-248).
        if channel != DeliveryChannel::Print && pause::is_paused(&self.db).await? {
            return Err(Error::conflict(
                "outgoing messages are paused; an administrator can resume them",
            ));
        }

        // 1a. A patient who can only be reached by letter is never sent a text, WhatsApp, email or portal
        //     message (CAS-10). This is the choke point every message passes through.
        if channel != DeliveryChannel::Print
            && crate::contact::letter_only(&self.db, person_id).await?
        {
            return Err(Error::conflict(
                "the recipient can only be contacted by letter",
            ));
        }

        // 1b. Never send to someone who has opted out of this channel (PILOT-7). This is the choke
        //     point every send passes through, so no caller can skip it.
        let address = self
            .resolve_recipient(channel, person_id, person_json)
            .await?;
        if consent::is_opted_out(&self.db, person_id, channel, address.as_deref()).await? {
            return Err(Error::conflict(format!(
                "the recipient has opted out of {} messages",
                channel_label(channel)
            )));
        }

        // 1b'. A kind the patient refused (a survey) is never sent, on any channel; a service message has no
        //      kind, so a refusal of surveys never holds back a reminder (TSC-11).
        if let Some(kind) = consent::template_kind(&self.db, template_id).await?
            && consent::refuses_kind(&self.db, person_id, address.as_deref(), kind.into()).await?
        {
            return Err(Error::conflict(format!(
                "the recipient has refused {} messages",
                kind.as_str()
            )));
        }

        // 1c. WhatsApp needs the patient's opt-in and a provider-approved template (CAP-13), when the rule is on.
        if channel == DeliveryChannel::WhatsApp {
            whatsapp::check(&self.db, person_id, template_id).await?;
        }

        Ok(address)
    }

    /// Persist the rendered letter, its audit row and its outbox event in one transaction, then tell
    /// in-process listeners.
    async fn persist_letter(
        &self,
        letter: GeneratedLetter,
        template_id: Uuid,
        person_id: Uuid,
        ctx: &UserContext,
    ) -> Result<GeneratedLetter> {
        let ctx_clone = ctx.clone();
        let letter_clone = letter;
        let persisted = self
            .db
            .in_txn::<_, GeneratedLetter>(|txn| {
                Box::pin(async move {
                    let l = LetterRepository::create_generated_letter(txn, &letter_clone).await?;
                    AuditLogRepository::log(
                        txn,
                        "generated_letter",
                        l.id,
                        "generate",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&l)),
                        &ctx_clone,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "LetterGenerated",
                        &serde_json::json!({
                            "letter_id": l.id,
                            "template_id": template_id,
                            "person_id": person_id,
                        }),
                    )
                    .await?;
                    Ok(l)
                })
            })
            .await?;
        self.publisher
            .publish(DomainEvent::new(
                "LetterGenerated",
                serde_json::json!({ "letter_id": persisted.id }),
            ))
            .await
            .log_warn("in-process event");
        Ok(persisted)
    }

    /// Send a stored letter: the portal needs no carrier (storing the message is delivering it); a
    /// text-style channel goes through its sender when one is switched on, and a failure is recorded on the
    /// letter, never lost.
    async fn deliver(
        &self,
        persisted: GeneratedLetter,
        checked: Option<String>,
        person_value: &serde_json::Value,
        ctx: &UserContext,
    ) -> Result<GeneratedLetter> {
        let channel = persisted.channel;
        let person_id = persisted.person_id;
        // The portal needs no carrier: storing the message is delivering it.
        if channel == DeliveryChannel::Portal {
            // Marking it sent and the audit row commit together, or neither is kept (NFR-25).
            let txn = self.db.begin_txn().await?;
            let updated = LetterRepository::mark_sent(&txn, persisted.id).await?;
            AuditLogRepository::log(
                &txn,
                "generated_letter",
                updated.id,
                "deliver_portal",
                None,
                None,
                ctx,
            )
            .await?;
            txn.commit().await.map_err(Error::Database)?;
            return Ok(updated);
        }

        let sender = self.senders.get(&channel).filter(|s| s.is_enabled());
        let letter = match sender {
            None => persisted,
            Some(sender) => {
                let label = channel_label(channel);
                // The profile and consent may have changed while rendering and committing.
                // Never substitute a new destination into an already generated letter.
                let decision = self
                    .check_may_send(channel, person_id, persisted.template_id, person_value)
                    .await
                    .and_then(|current| {
                        if current == checked {
                            Ok(())
                        } else {
                            Err(Error::conflict("the recipient changed before dispatch"))
                        }
                    });
                if let Err(error) = decision {
                    let txn = self.db.begin_txn().await?;
                    LetterRepository::mark_failed(&txn, persisted.id).await?;
                    AuditLogRepository::log_with(
                        &txn,
                        "generated_letter",
                        persisted.id,
                        &format!("send_{label}_blocked"),
                        None,
                        None,
                        None,
                        None,
                        ctx,
                    )
                    .await?;
                    txn.commit().await.map_err(Error::Database)?;
                    return Err(error);
                }
                match checked {
                    None => {
                        tracing::warn!(
                            target: "pas::message",
                            letter_id = %persisted.id,
                            person_id = %person_id,
                            channel = label,
                            "letter generated but upstream person has no contact point for the channel; leaving status=pending"
                        );
                        AuditLogRepository::log(
                            &self.db,
                            "generated_letter",
                            persisted.id,
                            &format!("send_{label}_skipped_no_recipient"),
                            None,
                            None,
                            ctx,
                        )
                        .await?;
                        persisted
                    }
                    Some(to) => {
                        // The attempt is recorded before anything leaves the building: if it cannot be
                        // written, nothing is sent (NFR-25). The outcome rows below are written after the
                        // send, which cannot be undone, so a failure there is logged; the attempt row means
                        // the send is never unrecorded.
                        AuditLogRepository::log(
                            &self.db,
                            "generated_letter",
                            persisted.id,
                            &format!("send_{label}_attempt"),
                            None,
                            Some(serde_json::json!({ "channel": label })),
                            ctx,
                        )
                        .await?;
                        match sender
                            .send(&to, &persisted.rendered_subject, &persisted.rendered_body)
                            .await
                        {
                            Ok(()) => {
                                match LetterRepository::mark_sent(&self.db, persisted.id).await {
                                    Ok(updated) => {
                                        AuditLogRepository::log(
                                            &self.db,
                                            "generated_letter",
                                            updated.id,
                                            &format!("send_{label}_ok"),
                                            None,
                                            Some(serde_json::json!({ "channel": label })),
                                            ctx,
                                        )
                                        .await
                                        .log_error("audit log write of a send's outcome (its attempt row is already written)");
                                        updated
                                    }
                                    Err(e) => {
                                        tracing::error!(
                                            letter_id = %persisted.id,
                                            channel = label,
                                            error = %e,
                                            "message was sent but marking the letter sent in the database failed"
                                        );
                                        persisted
                                    }
                                }
                            }
                            Err(_) => {
                                tracing::warn!(
                                    letter_id = %persisted.id,
                                    channel = label,
                                    failure_class = "sender_error",
                                    "message send failed"
                                );
                                AuditLogRepository::log(
                                    &self.db,
                                    "generated_letter",
                                    persisted.id,
                                    &format!("send_{label}_failed"),
                                    None,
                                    Some(serde_json::json!({ "channel": label })),
                                    ctx,
                                )
                                .await
                                .log_error("audit log write of a send's outcome (its attempt row is already written)");
                                LetterRepository::mark_failed(&self.db, persisted.id)
                                    .await
                                    .unwrap_or_else(|e| {
                                        tracing::error!(letter_id = %persisted.id, error = %e, "a failed send could not be recorded on the letter");
                                        persisted
                                    })
                            }
                        }
                    }
                }
            }
        };

        Ok(letter)
    }
}

/// Pluck the first phone telecom from an upstream Person JSON shape.
/// The upstream emits FHIR-flavored `telecom: [{ system, value, … }]`
/// arrays; this helper is intentionally tolerant of either FHIR-style
/// `"phone"` or PAS-style `"Phone"` system strings.
/// Refuse a template whose subject or body is not valid Tera, so a typo is caught when an
/// administrator saves it and not when a patient's reminder fails to render (FR-7).
pub fn validate_template_syntax(subject: &str, body_tera: &str) -> Result<()> {
    for (field, src) in [("subject", subject), ("body_tera", body_tera)] {
        if let Err(e) = tera::Tera::default().add_raw_template("t", src) {
            return Err(Error::validation(format!("{field}: {e}")));
        }
    }
    Ok(())
}

fn channel_label(channel: DeliveryChannel) -> &'static str {
    match channel {
        DeliveryChannel::Print => "print",
        DeliveryChannel::Email => "email",
        DeliveryChannel::Sms => "sms",
        DeliveryChannel::AppleMessages => "apple_messages",
        DeliveryChannel::WhatsApp => "whatsapp",
        DeliveryChannel::Portal => "portal",
    }
}

/// The email address the record allows today: never one marked old or outside its period (FR-250).
fn email_from_upstream(person: &serde_json::Value) -> Option<String> {
    contact_points::choose(person, contact_points::Kind::Email, contact_points::today())
}

/// The address a channel delivers to, or `None` when the person has no
/// suitable contact point (or the channel has no remote recipient, i.e. print).
pub(crate) fn recipient_for(
    channel: DeliveryChannel,
    person: &serde_json::Value,
) -> Option<String> {
    match channel {
        DeliveryChannel::Print | DeliveryChannel::Portal => None,
        DeliveryChannel::Email => email_from_upstream(person),
        DeliveryChannel::Sms | DeliveryChannel::WhatsApp => phone_from_upstream(person),
        DeliveryChannel::AppleMessages => {
            phone_from_upstream(person).or_else(|| email_from_upstream(person))
        }
    }
}

/// The number a text may go to today: never one marked old or outside its period, a mobile first (FR-250).
fn phone_from_upstream(person: &serde_json::Value) -> Option<String> {
    contact_points::choose(person, contact_points::Kind::Phone, contact_points::today())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tera_render_smoke() {
        let mut ctx = tera::Context::new();
        ctx.insert("name", "World");
        let out = tera::Tera::one_off("Hello {{ name }}", &ctx, false).unwrap();
        assert_eq!(out, "Hello World");
    }

    #[test]
    fn test_phone_from_upstream_finds_phone_lowercase_system() {
        let p = serde_json::json!({
            "telecom": [
                { "system": "email", "value": "a@b.io" },
                { "system": "phone", "value": "555-1234" },
            ]
        });
        assert_eq!(phone_from_upstream(&p), Some("555-1234".into()));
    }

    #[test]
    fn test_phone_from_upstream_finds_phone_capital_system() {
        let p = serde_json::json!({
            "telecom": [
                { "system": "Phone", "value": "555-9999" },
            ]
        });
        assert_eq!(phone_from_upstream(&p), Some("555-9999".into()));
    }

    #[test]
    fn test_phone_from_upstream_returns_none_when_no_phone() {
        let p = serde_json::json!({
            "telecom": [
                { "system": "email", "value": "a@b.io" },
            ]
        });
        assert!(phone_from_upstream(&p).is_none());
    }

    #[test]
    fn test_template_syntax_is_checked_for_subject_and_body() {
        assert!(
            validate_template_syntax(
                "Hello {{ patient.name.given }}",
                "Seen at {{ appointment.start }}"
            )
            .is_ok()
        );
        assert!(validate_template_syntax("plain", "also plain").is_ok());
        let bad_body = validate_template_syntax("ok", "{{ unclosed")
            .unwrap_err()
            .to_string();
        assert!(bad_body.contains("body_tera"), "{bad_body}");
        assert!(
            validate_template_syntax("{% if %}", "ok")
                .unwrap_err()
                .to_string()
                .contains("subject")
        );
        assert!(validate_template_syntax("ok", "{% for x in %}{% endfor %}").is_err());
    }

    #[test]
    fn test_recipient_for_channels() {
        let p = serde_json::json!({
            "telecom": [
                { "system": "email", "value": "a@b.io" },
                { "system": "phone", "value": "555-1234" },
            ]
        });
        assert_eq!(
            recipient_for(DeliveryChannel::Email, &p),
            Some("a@b.io".into())
        );
        assert_eq!(
            recipient_for(DeliveryChannel::Sms, &p),
            Some("555-1234".into())
        );
        assert_eq!(
            recipient_for(DeliveryChannel::WhatsApp, &p),
            Some("555-1234".into())
        );
        assert_eq!(
            recipient_for(DeliveryChannel::AppleMessages, &p),
            Some("555-1234".into())
        );
        assert_eq!(recipient_for(DeliveryChannel::Print, &p), None);
        let email_only =
            serde_json::json!({ "telecom": [{ "system": "email", "value": "a@b.io" }] });
        assert_eq!(
            recipient_for(DeliveryChannel::AppleMessages, &email_only),
            Some("a@b.io".into())
        );
        assert_eq!(recipient_for(DeliveryChannel::WhatsApp, &email_only), None);
    }

    #[test]
    fn test_phone_from_upstream_returns_none_when_telecom_missing() {
        let p = serde_json::json!({ "name": { "family": "Doe" } });
        assert!(phone_from_upstream(&p).is_none());
    }

    #[test]
    fn every_channel_has_its_own_label() {
        let labels: Vec<&str> = [
            DeliveryChannel::Print,
            DeliveryChannel::Email,
            DeliveryChannel::Sms,
            DeliveryChannel::AppleMessages,
            DeliveryChannel::WhatsApp,
            DeliveryChannel::Portal,
        ]
        .into_iter()
        .map(channel_label)
        .collect();
        assert_eq!(
            labels,
            [
                "print",
                "email",
                "sms",
                "apple_messages",
                "whatsapp",
                "portal"
            ]
        );
    }

    #[test]
    fn a_recipient_is_found_by_channel_or_there_is_none() {
        let both = serde_json::json!({ "telecom": [
            { "system": "EMAIL", "value": "a@b.io" },
            { "system": "sms", "value": "555-0100" },
        ] });
        let email_only =
            serde_json::json!({ "telecom": [{ "system": "email", "value": "a@b.io" }] });
        let phone_only =
            serde_json::json!({ "telecom": [{ "system": "phone", "value": "555-0101" }] });
        let nothing = serde_json::json!({ "telecom": [{ "system": "url", "value": "x" }, {}] });
        let no_telecom = serde_json::json!({});
        use DeliveryChannel as C;
        assert_eq!(recipient_for(C::Email, &both).as_deref(), Some("a@b.io"));
        assert_eq!(recipient_for(C::Sms, &both).as_deref(), Some("555-0100"));
        assert_eq!(
            recipient_for(C::WhatsApp, &phone_only).as_deref(),
            Some("555-0101")
        );
        // Apple Messages prefers a phone and falls back to an email.
        assert_eq!(
            recipient_for(C::AppleMessages, &both).as_deref(),
            Some("555-0100")
        );
        assert_eq!(
            recipient_for(C::AppleMessages, &email_only).as_deref(),
            Some("a@b.io")
        );
        assert_eq!(recipient_for(C::Email, &phone_only), None);
        assert_eq!(recipient_for(C::Sms, &email_only), None);
        for c in [C::Print, C::Portal] {
            assert_eq!(
                recipient_for(c, &both),
                None,
                "{c:?} has no remote recipient"
            );
        }
        for c in [C::Email, C::Sms, C::AppleMessages] {
            assert_eq!(recipient_for(c, &nothing), None);
            assert_eq!(recipient_for(c, &no_telecom), None);
        }
    }

    #[test]
    fn a_template_that_is_not_tera_is_refused_naming_the_field() {
        assert!(
            validate_template_syntax("Hello {{ name }}", "Body {% if x %}y{% endif %}").is_ok()
        );
        let e = validate_template_syntax("{{ oops", "fine")
            .unwrap_err()
            .to_string();
        assert!(e.contains("subject"), "{e}");
        let e = validate_template_syntax("fine", "{% if %}")
            .unwrap_err()
            .to_string();
        assert!(e.contains("body_tera"), "{e}");
    }

    #[tokio::test]
    async fn unwired_person_client_sms_arc_and_render_errors_are_reported() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = CommunicationService::new(
            pool,
            Arc::new(crate::streaming::InMemoryEventPublisher::new()),
        );
        assert!(!svc.sms_provider_arc().is_enabled());

        let ctx = UserContext::system();
        let pid = Uuid::new_v4();
        let tid = Uuid::new_v4();
        assert!(matches!(
            svc.recipient(pid, DeliveryChannel::Sms, &ctx)
                .await
                .unwrap_err(),
            Error::Upstream(_)
        ));
        assert!(matches!(
            svc.preview_letter(tid, pid, serde_json::json!({}), &ctx)
                .await
                .unwrap_err(),
            Error::Upstream(_)
        ));
        assert!(matches!(
            svc.generate_letter_for(
                tid,
                pid,
                None,
                DeliveryChannel::Sms,
                serde_json::json!({}),
                "test",
                None,
                &ctx
            )
            .await
            .unwrap_err(),
            Error::Upstream(_)
        ));

        let bad_body = crate::models::communication::LetterTemplate::new(
            "t".into(),
            "ok".into(),
            "{{ missing_var }}".into(),
        );
        assert!(matches!(
            svc.render_template(&bad_body, &serde_json::json!({}), &serde_json::json!({}))
                .unwrap_err(),
            Error::Render(_)
        ));
        let bad_subj = crate::models::communication::LetterTemplate::new(
            "t".into(),
            "{{ missing_var }}".into(),
            "ok".into(),
        );
        assert!(matches!(
            svc.render_template(&bad_subj, &serde_json::json!({}), &serde_json::json!({}))
                .unwrap_err(),
            Error::Render(_)
        ));
    }
}
