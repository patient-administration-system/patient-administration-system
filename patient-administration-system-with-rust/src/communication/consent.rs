//! Consent, opt-out and quiet hours for outbound messages (PILOT-7, tasks.md NOT-5).
//!
//! The rules, written down (see also `governance/messaging-rules.md`):
//!
//! 1. **These are service messages** (appointment reminders, changes, replies to a patient): sent for
//!    the delivery of care, not marketing. PECR's consent rule for electronic marketing does not apply
//!    to them, but UK GDPR does, and a patient's wish to stop is always honoured.
//! 2. **STOP means stop.** A patient who texts STOP (or STOPIO) gets no more text-style messages (SMS,
//!    WhatsApp, Apple Messages), at that number, from this system, until they text START. It is held against the number as well as the
//!    person, so a STOP from a shared or unmatched number still works.
//! 3. **Quiet hours defer, never drop.** Text-style channels (SMS, WhatsApp, Apple Messages) are not used
//!    overnight (default 21:00 to 08:00 clinic time). A reminder due then waits for the morning; nothing
//!    is lost. Email and the portal are not intrusive and are not held back.
//! 4. **No marketing is sent by this system.** There is no marketing template category. If one is ever
//!    added it MUST require an active `Marketing` consent and PECR-compliant opt-in.

use crate::db::sql::{Conn, Stmt};
use uuid::Uuid;

use crate::Result;
use crate::db::row::RowExt;
use crate::models::communication::{
    DeliveryChannel, OptOutChannel, OptOutSource, OptionalKind, TemplateKind,
};
pub use patient_administration_system_domain::communication::consent::{
    DEFAULT_QUIET_HOURS, QuietHours, TEXT_CHANNELS, address_subject, is_intrusive, optout_channel,
    person_subject,
};

/// Has the person, or the address, opted out of this channel?
pub async fn is_opted_out<C: Conn>(
    conn: &C,
    person: Uuid,
    channel: DeliveryChannel,
    address: Option<&str>,
) -> Result<bool> {
    let Some(ch) = optout_channel(channel) else {
        return Ok(false);
    };
    let mut subjects = vec![person_subject(person)];
    if let Some(a) = address {
        subjects.push(address_subject(a));
    }
    let row = conn
        .one(Stmt::new("SELECT 1 AS hit FROM message_optouts WHERE channel = $1 AND subject = ANY($2) AND resumed_at IS NULL LIMIT 1",
            [ch.as_str().into(), subjects.into()],
        ))
.await?;
    Ok(row.is_some())
}

/// Record an opt-out (idempotent; an earlier START is overturned).
pub async fn record_optout<C: Conn>(
    conn: &C,
    subject: &str,
    channel: OptOutChannel,
    source: OptOutSource,
    by: Option<&str>,
) -> Result<()> {
    conn.run(Stmt::new("INSERT INTO message_optouts (id, subject, channel, source, recorded_by) VALUES ($1,$2,$3,$4,$5) \
         ON CONFLICT (subject, channel) DO UPDATE SET opted_out_at = now(), resumed_at = NULL, source = EXCLUDED.source, \
           recorded_by = EXCLUDED.recorded_by",
        [Uuid::new_v4().into(), subject.into(), channel.as_str().into(), source.as_str().into(), by.map(String::from).into()],
    ))
.await?;
    Ok(())
}

/// Has the person, or the address, refused this kind of message (TSC-11)? A service message has no kind
/// and is never refused here.
pub async fn refuses_kind<C: Conn>(
    conn: &C,
    person: Uuid,
    address: Option<&str>,
    kind: OptionalKind,
) -> Result<bool> {
    let mut subjects = vec![person_subject(person)];
    if let Some(a) = address {
        subjects.push(address_subject(a));
    }
    let row = conn
        .one(Stmt::new(
            "SELECT 1 AS hit FROM message_kind_refusals WHERE kind = $1 AND subject = ANY($2) AND resumed_at IS NULL LIMIT 1",
            [kind.as_str().into(), subjects.into()],
        ))
        .await?;
    Ok(row.is_some())
}

/// Record that `subject` refuses a kind of message (idempotent; an earlier resume is overturned).
pub async fn refuse_kind<C: Conn>(
    conn: &C,
    subject: &str,
    kind: OptionalKind,
    source: OptOutSource,
    by: Option<&str>,
) -> Result<()> {
    conn.run(Stmt::new(
        "INSERT INTO message_kind_refusals (subject, kind, source, recorded_by) VALUES ($1,$2,$3,$4) \
         ON CONFLICT (subject, kind) DO UPDATE SET refused_at = now(), resumed_at = NULL, source = EXCLUDED.source, \
           recorded_by = EXCLUDED.recorded_by",
        [subject.into(), kind.as_str().into(), source.as_str().into(), by.map(String::from).into()],
    ))
    .await?;
    Ok(())
}

/// `subject` will take this kind of message again. Returns whether a refusal was active.
pub async fn resume_kind<C: Conn>(conn: &C, subject: &str, kind: OptionalKind) -> Result<bool> {
    let r = conn
        .run(Stmt::new(
            "UPDATE message_kind_refusals SET resumed_at = now() WHERE subject = $1 AND kind = $2 AND resumed_at IS NULL",
            [subject.into(), kind.as_str().into()],
        ))
        .await?;
    Ok(r.rows_affected() > 0)
}

/// The kind of the template group `template_id` belongs to, or none for a service message.
pub async fn template_kind<C: Conn>(conn: &C, template_id: Uuid) -> Result<Option<TemplateKind>> {
    let row = conn
        .one(Stmt::new(
            "SELECT k.kind FROM letter_templates t JOIN template_message_kinds k ON k.template_name = t.name WHERE t.id = $1",
            [template_id.into()],
        ))
        .await?;
    match row {
        None => Ok(None),
        Some(r) => Ok(Some(r.col::<String>("kind")?.parse().map_err(|_| {
            crate::Error::internal("template_message_kinds has an unknown kind")
        })?)),
    }
}

/// The patient asked to hear from us again. Returns whether anything was active.
pub async fn resume<C: Conn>(conn: &C, subject: &str, channel: OptOutChannel) -> Result<bool> {
    let r = conn
        .run(Stmt::new("UPDATE message_optouts SET resumed_at = now() WHERE subject = $1 AND channel = $2 AND resumed_at IS NULL",
            [subject.into(), channel.as_str().into()],
        ))
.await?;
    Ok(r.rows_affected() > 0)
}
