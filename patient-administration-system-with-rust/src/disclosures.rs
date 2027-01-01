//! What left this service about one person, and to whom (OEMR-3, FR-239).
//!
//! Most sends already name the person in their own record: a message or letter (`generated_letters`, with the
//! carrier from its receipts), a postal print batch (`print_batch_letters`) and a transport booking
//! (`transport_bookings`). Those are read where they are. An event sent by the outbox dispatcher, or to a
//! subscriber, usually names only a record (an appointment, an encounter), so when one is sent this module writes a
//! `disclose` row to `audit_log` under the person that record belongs to, with the recipients and the event type,
//! never the payload. The analytics feed is not listed: it holds bands and counts, never a person.
//!
//! [`list`] answers `GET /api/patients/{id}/disclosures`: the newest sends first, each with its path, recipients,
//! time and kind, and no message content.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::Result;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt};

/// The `audit_log` action of a recorded send.
pub const ACTION: &str = "disclose";

/// The ids an event payload may carry, in the order tried, and how each leads to its person.
const LINKS: &[(&str, &str)] = &[
    (
        "appointment_id",
        "SELECT person_id FROM appointments WHERE id = $1",
    ),
    (
        "entry_id",
        "SELECT person_id FROM waitlist_entries WHERE id = $1",
    ),
    (
        "encounter_id",
        "SELECT person_id FROM encounters WHERE id = $1",
    ),
    (
        "admission_id",
        "SELECT e.person_id FROM admissions a JOIN encounters e ON e.id = a.encounter_id WHERE a.id = $1",
    ),
    ("account_id", "SELECT person_id FROM accounts WHERE id = $1"),
    (
        "coverage_id",
        "SELECT person_id FROM coverages WHERE id = $1",
    ),
    (
        "pathway_id",
        "SELECT person_id FROM rtt_pathways WHERE id = $1",
    ),
    (
        "series_id",
        "SELECT person_id FROM appointment_series WHERE id = $1",
    ),
    (
        "letter_id",
        "SELECT person_id FROM generated_letters WHERE id = $1",
    ),
    (
        "suspicion_id",
        "SELECT person_id FROM suspected_conditions WHERE id = $1",
    ),
];

fn uuid_at(payload: &Value, key: &str) -> Option<Uuid> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
}

/// The person an event is about: its `person_id`, or the person of the first record it names. `None` when it
/// names no one (a slot released, a tolerance alert).
pub async fn person_of<C: Conn>(conn: &C, payload: &Value) -> Result<Option<Uuid>> {
    if let Some(p) = uuid_at(payload, "person_id") {
        return Ok(Some(p));
    }
    for (key, sql) in LINKS {
        let Some(id) = uuid_at(payload, key) else {
            continue;
        };
        if let Some(row) = conn.one(Stmt::new(*sql, [id.into()])).await? {
            let person: Option<Uuid> = row.col("person_id")?;
            if person.is_some() {
                return Ok(person);
            }
        }
    }
    Ok(None)
}

/// The scheme, host and port of an endpoint, never its path or query, which can carry a token.
pub fn origin(endpoint: &str) -> String {
    match reqwest::Url::parse(endpoint) {
        Ok(u) => u.origin().ascii_serialization(),
        Err(_) => "an endpoint that does not parse".to_string(),
    }
}

/// Record that an event about someone was sent to `recipients` by `path` (`event` or `subscription`).
/// Writes nothing, and answers `false`, when there were no recipients or the event names nobody.
pub async fn record<C: Conn>(
    conn: &C,
    payload: &Value,
    path: &str,
    event_type: &str,
    recipients: &[String],
    source_id: Uuid,
) -> Result<bool> {
    if recipients.is_empty() {
        return Ok(false);
    }
    let Some(person) = person_of(conn, payload).await? else {
        return Ok(false);
    };
    AuditLogRepository::log_with(
        conn,
        "patient",
        person,
        ACTION,
        None,
        None,
        None,
        Some(json!({
            "path": path,
            "event_type": event_type,
            "recipients": recipients,
            "source_id": source_id,
        })),
        &UserContext::system(),
    )
    .await?;
    Ok(true)
}

/// One send, as the answer lists it.
fn entry(path: &str, recipients: Value, at: Value, kind: Value, reference: Value) -> Value {
    json!({ "path": path, "recipients": recipients, "at": at, "kind": kind, "ref": reference })
}

/// The newest `limit` sends about `person` across every path, newest first.
pub async fn list<C: Conn>(conn: &C, person: Uuid, limit: i64) -> Result<Value> {
    // One more than asked for of each, to know whether there are more.
    // RCA-DECL-1: the caller has checked that `limit` is at most 500, so this is not the fallback.
    let (most, limit) = (limit, limit.checked_add(1).unwrap_or(limit));
    let mut out: Vec<(jiff::Timestamp, Value)> = Vec::new();
    for r in conn
        .all(Stmt::new(
            "SELECT at, context FROM audit_log WHERE entity_type = 'patient' AND entity_id = ANY($1) AND action = 'disclose' \
             ORDER BY at DESC LIMIT $2",
            [
                crate::retired_ids::all_of(conn, person).await?.into(),
                limit.into(),
            ],
        ))
        .await?
    {
        let at: jiff::Timestamp = r.col("at")?;
        let c: Option<Value> = r.col("context")?;
        let c = c.unwrap_or(Value::Null);
        out.push((at, entry(
            c.get("path").and_then(Value::as_str).unwrap_or("event"),
            c.get("recipients").cloned().unwrap_or(Value::Null),
            json!(at),
            c.get("event_type").cloned().unwrap_or(Value::Null),
            c.get("source_id").cloned().unwrap_or(Value::Null),
        )));
    }
    for r in conn
        .all(Stmt::new(
            "SELECT g.id, g.channel, g.sent_at, \
               EXISTS (SELECT 1 FROM message_receipts b WHERE b.letter_id = g.id AND b.event = 'bounced') AS bounced, \
               (SELECT m.carrier FROM message_receipts m WHERE m.letter_id = g.id ORDER BY m.occurred_at, m.id LIMIT 1) AS carrier \
             FROM generated_letters g \
             WHERE g.person_id = $1 AND g.status IN ('sent', 'failed') AND g.sent_at IS NOT NULL AND g.channel NOT IN ('print', 'portal') \
             ORDER BY g.sent_at DESC LIMIT $2",
            [person.into(), limit.into()],
        ))
        .await?
    {
        let id: Uuid = r.col("id")?;
        let channel: String = r.col("channel")?;
        let at: jiff::Timestamp = r.col("sent_at")?;
        let carrier: Option<String> = r.col("carrier")?;
        // Before a receipt arrives, the carrier is known only as the channel's.
        let to = carrier.unwrap_or_else(|| format!("{channel} carrier"));
        let mut said = entry("message", json!([to]), json!(at), json!(channel), json!(id));
        // It left, so it is listed; it did not arrive (FND-175).
        if r.col::<bool>("bounced")? {
            patient_administration_system_domain::jsonx::set(&mut said, "bounced", json!(true));
        }
        out.push((at, said));
    }
    for r in conn
        .all(Stmt::new(
            "SELECT g.id, b.id AS batch_id, b.sent_at FROM print_batch_letters l \
             JOIN print_batches b ON b.id = l.batch_id JOIN generated_letters g ON g.id = l.letter_id \
             WHERE g.person_id = $1 AND b.sent_at IS NOT NULL ORDER BY b.sent_at DESC LIMIT $2",
            [person.into(), limit.into()],
        ))
        .await?
    {
        let id: Uuid = r.col("id")?;
        let batch: Uuid = r.col("batch_id")?;
        let at: jiff::Timestamp = r.col("sent_at")?;
        out.push((at, entry(
            "print",
            json!([format!("postal print batch {batch}")]),
            json!(at),
            json!("letter"),
            json!(id),
        )));
    }
    for r in conn
        .all(Stmt::new(
            "SELECT id, status, asked_at FROM transport_bookings \
             WHERE person_id = $1 AND asked_at IS NOT NULL ORDER BY asked_at DESC LIMIT $2",
            [person.into(), limit.into()],
        ))
        .await?
    {
        let id: Uuid = r.col("id")?;
        let status: String = r.col("status")?;
        let at: jiff::Timestamp = r.col("asked_at")?;
        out.push((
            at,
            entry(
                "transport",
                json!(["transport provider"]),
                json!(at),
                json!(status),
                json!(id),
            ),
        ));
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    // A limit too large for usize keeps everything, which the per-path limits already bound.
    let most = usize::try_from(most).unwrap_or(usize::MAX);
    let truncated = out.len() > most;
    out.truncate(most);
    let out: Vec<Value> = out.into_iter().map(|(_, v)| v).collect();
    Ok(json!({
        "person_id": person,
        "disclosures": out,
        // Older ones are not shown: ask for more, or for the whole record (the subject access export).
        "truncated": truncated,
        "not_listed": [{
            "path": "analytics",
            "reason": "the analytics feed holds age bands, deprivation quintiles and counts, never a person or a record id",
        }],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_keeps_no_path_or_query() {
        assert_eq!(
            origin("https://hooks.example.test:8443/pas/events?token=secret"),
            "https://hooks.example.test:8443"
        );
        assert!(!origin("not a url").contains("not a url"));
    }

    #[test]
    fn a_payload_id_that_is_not_a_uuid_names_nobody() {
        assert_eq!(
            uuid_at(&json!({"person_id": "Jane Doe"}), "person_id"),
            None
        );
        assert_eq!(uuid_at(&json!({}), "person_id"), None);
    }
}
