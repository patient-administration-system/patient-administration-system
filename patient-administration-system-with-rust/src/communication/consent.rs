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

use crate::db::sql::{Conn, Pool, Stmt, Transact};
use uuid::Uuid;

use crate::Result;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::row::RowExt;
use crate::models::communication::{
    DeliveryChannel, OptOutChannel, OptOutSource, OptionalKind, TemplateKind,
};
pub use patient_administration_system_domain::communication::consent::{
    DEFAULT_QUIET_HOURS, MARKETING_POLICY_ENV, MarketingConsentPolicy, QuietHours, TEXT_CHANNELS,
    address_subject, is_intrusive, optout_channel, person_subject,
};

/// The subjects an opt-out for this person at this address may be held against, and a pattern for the rest. A STOP is
/// held against the number in E.164, but person-service may hold `07700 900123` or `447700900123` (FR-49). When the
/// number cannot be put in E.164, because `PAS_DEFAULT_COUNTRY_CODE` is not set, any opt-out for a number that ends
/// the same way counts: better a message not sent than one sent after STOP.
pub(crate) fn subjects(person: Uuid, address: Option<&str>) -> (Vec<String>, Option<String>) {
    let mut exact = vec![person_subject(person)];
    let Some(address) = address else {
        return (exact, None);
    };
    exact.push(address_subject(address));
    if address.contains('@') {
        return (exact, None);
    }
    let country = crate::config::env::text("PAS_DEFAULT_COUNTRY_CODE");
    if let Ok(number) = crate::contact::normalise_e164(address, country.as_deref()) {
        exact.push(address_subject(&number));
        return (exact, None);
    }
    let digits: String = address.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_start_matches('0');
    // Shorter than any whole number: it would match strangers.
    let ending = (digits.len() >= 7).then(|| address_subject(&format!("+%{digits}")));
    (exact, ending)
}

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
    let (subjects, ending) = subjects(person, address);
    let row = conn
        .one(Stmt::new("SELECT 1 AS hit FROM message_optouts WHERE channel = $1 AND (subject = ANY($2) OR subject LIKE $3) AND resumed_at IS NULL LIMIT 1",
            [ch.as_str().into(), subjects.into(), ending.into()],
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
    let (subjects, ending) = subjects(person, address);
    let row = conn
        .one(Stmt::new(
            "SELECT 1 AS hit FROM message_kind_refusals WHERE kind = $1 AND (subject = ANY($2) OR subject LIKE $3) AND resumed_at IS NULL LIMIT 1",
            [kind.as_str().into(), subjects.into(), ending.into()],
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

/// What a patient chose about the messages they get, or staff recorded for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Stop(OptOutChannel),
    Resume(OptOutChannel),
    RefuseKind(OptionalKind),
    AcceptKind(OptionalKind),
}

/// Record a choice of `person`'s with its audit row, in one transaction: the change is not kept without it (NFR-1,
/// NFR-25). Returns whether there was anything to change; lifting what was never set changes, and records, nothing.
pub async fn record_choice(
    db: &Pool,
    person: Uuid,
    choice: Choice,
    source: OptOutSource,
    ctx: &UserContext,
) -> Result<bool> {
    record_for(
        db,
        &person_subject(person),
        ("patient", person),
        choice,
        source,
        ctx,
    )
    .await
}

/// The same for a number or email address, whoever it belongs to. The audit row names it by a digest: the address is in
/// `message_optouts` or `message_kind_refusals`, not in the log.
pub async fn record_address_choice(
    db: &Pool,
    address: &str,
    choice: Choice,
    source: OptOutSource,
    ctx: &UserContext,
) -> Result<bool> {
    let id = Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        address.trim().to_lowercase().as_bytes(),
    );
    record_for(
        db,
        &address_subject(address),
        ("contact_address", id),
        choice,
        source,
        ctx,
    )
    .await
}

async fn record_for(
    db: &Pool,
    subject: &str,
    (entity, id): (&str, Uuid),
    choice: Choice,
    source: OptOutSource,
    ctx: &UserContext,
) -> Result<bool> {
    let by = ctx.user_id.as_deref();
    let txn = db.begin_txn().await?;
    let (changed, action, what) = match choice {
        Choice::Stop(ch) => {
            record_optout(&txn, subject, ch, source, by).await?;
            (true, "opt_out", ("channel", ch.as_str()))
        }
        Choice::Resume(ch) => (
            resume(&txn, subject, ch).await?,
            "opt_out_lifted",
            ("channel", ch.as_str()),
        ),
        Choice::RefuseKind(kind) => {
            refuse_kind(&txn, subject, kind, source, by).await?;
            (true, "message_kind_refused", ("kind", kind.as_str()))
        }
        Choice::AcceptKind(kind) => (
            resume_kind(&txn, subject, kind).await?,
            "message_kind_refusal_lifted",
            ("kind", kind.as_str()),
        ),
    };
    if !changed {
        return Ok(false);
    }
    AuditLogRepository::log(
        &txn,
        entity,
        id,
        action,
        None,
        Some(serde_json::json!({ (what.0): what.1, "source": source.as_str() })),
        ctx,
    )
    .await?;
    txn.commit().await.map_err(crate::Error::Database)?;
    Ok(true)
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
