//! The postal letter print queue (NOT-7).
//!
//! `print` letters wait in a queue. A person exports a batch for the mail house, which makes a batch of the
//! oldest queued letters that have an address; the mail house prints and posts them; a person then marks
//! the batch sent, which flips exactly the letters in it to `sent`.
//!
//! - **The address is not stored.** It is read from person-service when the batch is exported and goes only
//!   into the export. A letter whose patient has no address on record stays in the queue and is reported
//!   as skipped, so it is never silently lost or marked sent. It does not hold up the letters behind it. If
//!   person-service cannot answer, the export fails and nothing changes.
//! - **A letter is in at most one batch**, so two people exporting at once get different letters.
//! - **Marking sent is once, by a named person**, and flips exactly the batch's letters.
//! - **A patient who has opted out of nothing here:** postal letters are not a text-style channel, so
//!   STOP does not apply; a patient's choice of channel (CAP-4, CAS-10) decides whether one is made at all.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use patient_administration_system_domain::arith::in_range;
use std::sync::Arc;

use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::upstream::{PersonClient, UserContext as UpstreamUserContext};
use crate::{Error, Result};

pub const MAX_BATCH: i64 = 500;

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct QueuedLetter {
    pub letter_id: Uuid,
    pub created_at: Timestamp,
    pub subject: String,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ExportRow {
    pub reference: Uuid,
    pub name: String,
    pub address: String,
    pub subject: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Batch {
    pub batch_id: Uuid,
    pub rows: Vec<ExportRow>,
    /// Queued letters left out because the patient has no postal address on record.
    pub skipped_no_address: usize,
}

impl Batch {
    pub fn to_csv(&self) -> String {
        let mut out = String::from("reference,name,address,subject,body\n");
        for r in &self.rows {
            out.push_str(&format!(
                "{},{},{},{},{}\n",
                r.reference,
                patient_administration_system_domain::csv::field(&r.name),
                patient_administration_system_domain::csv::field(&r.address),
                patient_administration_system_domain::csv::field(&r.subject),
                patient_administration_system_domain::csv::field(&r.body)
            ));
        }
        out
    }
}

/// The name a printed letter is addressed to: the record's own text for the name when it has one, else its
/// given names and family name; the same reading of the record as a message template gets (FR-249).
fn display_name(p: &crate::upstream::Person) -> String {
    let person =
        crate::communication::names::for_templates(&serde_json::Value::Object(p.data.clone()));
    person
        .get("name")
        .and_then(|n| n.get("text"))
        .and_then(|t| t.as_str())
        // RCA-DECL-1: a person with no name at all is printed with a blank name.
        .unwrap_or("")
        .to_string()
}

pub struct PrintService {
    db: Pool,
    person_client: Option<Arc<dyn PersonClient>>,
}

impl PrintService {
    pub fn new(db: Pool) -> Self {
        Self {
            db,
            person_client: None,
        }
    }

    pub fn with_person_client(&self, p: Arc<dyn PersonClient>) -> Self {
        Self {
            db: self.db.clone(),
            person_client: Some(p),
        }
    }

    /// Queued letters: print, pending, in no batch, oldest first.
    pub async fn queue(&self, limit: i64) -> Result<(i64, Vec<QueuedLetter>)> {
        let limit = in_range("limit", limit, 1, 500)?;
        let total = self
            .db
            .one(Stmt::text("SELECT count(*) AS n FROM generated_letters g WHERE g.channel = 'print' AND g.status = 'pending' \
                 AND NOT EXISTS (SELECT 1 FROM print_batch_letters b WHERE b.letter_id = g.id)"
                    .to_string(),
            ))
.await?
            .ok_or_else(|| Error::internal("count returned no row"))?
            .col::<i64>("n")?;
        let rows = self
            .db
            .all(Stmt::new(
                "SELECT g.id, g.created_at, g.rendered_subject FROM generated_letters g \
                 WHERE g.channel = 'print' AND g.status = 'pending' \
                   AND NOT EXISTS (SELECT 1 FROM print_batch_letters b WHERE b.letter_id = g.id) \
                 ORDER BY g.created_at LIMIT $1",
                [limit.into()],
            ))
            .await?;
        let items = rows
            .iter()
            .map(|r| {
                Ok(QueuedLetter {
                    letter_id: r.col("id")?,
                    created_at: r.col("created_at")?,
                    subject: r.col("rendered_subject")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((total, items))
    }

    /// Make a batch of up to `limit` queued letters that have a postal address, and return the export.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
    )]
    pub async fn export_batch(
        &self,
        limit: i64,
        created_by: &str,
        ctx: &UserContext,
    ) -> Result<Batch> {
        let created_by =
            crate::validation::named_person(created_by, "a batch names who made it (created_by)")?;
        let people = self.person_client.as_ref().ok_or_else(|| {
            Error::upstream("print export needs person-service for postal addresses")
        })?;
        let limit = in_range("limit", limit, 1, MAX_BATCH)?;
        let upstream = UpstreamUserContext {
            user_id: ctx.user_id.clone(),
            user_ip: ctx.user_ip.clone(),
            user_agent: ctx.user_agent.clone(),
        };
        let wanted = usize::try_from(limit)
            .map_err(|_| Error::internal("the batch limit is out of range"))?;
        let batch_id = Uuid::new_v4();
        let created_by = created_by.to_string();
        let ctx2 = ctx.clone();
        let people = people.clone();
        let (rows, skipped) = self
            .db
            .in_txn::<_, (Vec<ExportRow>, usize)>(|txn| {
                Box::pin(async move {
                    // Exports take turns. Without this, a second export whose snapshot predates the first one's
                    // commit can lock the same letters (the lock is gone by then) and trip the unique constraint
                    // on `print_batch_letters`. The lock is held until this transaction ends, and the query below
                    // takes its snapshot after it.
                    txn.run(Stmt::text("SELECT pg_advisory_xact_lock(7011)".to_string(),
                    ))
.await?;
                    txn.run(Stmt::new("INSERT INTO print_batches (id, created_by) VALUES ($1,$2)",
                        [batch_id.into(), created_by.clone().into()],
                    ))
.await?;
                    let (mut rows, mut skipped) = (Vec::new(), 0usize);
                    // The last letter looked at. A letter with no address stays queued, so the search goes on past
                    // it: otherwise enough of them at the front would stop every letter behind them (FR-111).
                    let mut after: Option<(Timestamp, Uuid)> = None;
                    while rows.len() < wanted {
                        // Lock the oldest queued letter not looked at yet, skipping any another export has locked.
                        let Some(l) = txn
                            .one(Stmt::new("SELECT g.id, g.created_at, g.person_id, g.rendered_subject, g.rendered_body FROM generated_letters g \
                                 WHERE g.channel = 'print' AND g.status = 'pending' \
                                   AND NOT EXISTS (SELECT 1 FROM print_batch_letters b WHERE b.letter_id = g.id) \
                                   AND ($1::timestamptz IS NULL OR (g.created_at, g.id) > ($1, $2)) \
                                 ORDER BY g.created_at, g.id LIMIT 1 FOR UPDATE SKIP LOCKED",
                                [after.map(|(at, _)| at).into(), after.map(|(_, id)| id).into()],
                            ))
                            .await?
                        else {
                            break;
                        };
                        let id: Uuid = l.col("id")?;
                        after = Some((l.col("created_at")?, id));
                        // A person who is not on record has no address. Any other failure is not an answer about the
                        // address, so it ends the export with nothing changed.
                        let person = match people.get(l.col("person_id")?, &upstream).await {
                            Err(e) if !matches!(e, Error::NotFound(_)) => return Err(e),
                            found => found,
                        };
                        let address = person.as_ref().ok().and_then(crate::transport::pickup_address);
                        let Some(address) = address else {
                            skipped += 1;
                            continue;
                        };
                        txn.run(Stmt::new("INSERT INTO print_batch_letters (batch_id, letter_id) VALUES ($1,$2)",
                            [batch_id.into(), id.into()],
                        ))
.await?;
                        rows.push(ExportRow {
                            reference: id,
                            // RCA-DECL-1: a person who cannot be found is printed with a blank name; the address is still the recipient.
                            name: person.as_ref().map(display_name).unwrap_or(String::new()),
                            address,
                            subject: l.col("rendered_subject")?,
                            body: l.col("rendered_body")?,
                        });
                    }
                    if rows.is_empty() {
                        return Err(Error::conflict(
                            "there are no queued letters with a postal address to export",
                        ));
                    }
                    AuditLogRepository::log(
                        txn,
                        "print_batch",
                        batch_id,
                        "exported",
                        None,
                        Some(serde_json::json!({ "letters": rows.len(), "skipped_no_address": skipped })),
                        &ctx2,
                    )
                    .await?;
                    Ok((rows, skipped))
                })
            })
.await?;
        Ok(Batch {
            batch_id,
            rows,
            skipped_no_address: skipped,
        })
    }

    /// The mail house has the batch: flip exactly its letters to sent. Once, by a named person.
    pub async fn mark_sent(
        &self,
        batch_id: Uuid,
        sent_by: &str,
        ctx: &UserContext,
    ) -> Result<usize> {
        let sent_by = crate::validation::named_person(
            sent_by,
            "a batch is marked sent by a named person (sent_by)",
        )?
        .to_string();
        let ctx = ctx.clone();
        self.db
            .in_txn::<_, usize>(|txn| {
                Box::pin(async move {
                    let claimed = txn
                        .run(Stmt::new("UPDATE print_batches SET sent_at = now(), sent_by = $2 WHERE id = $1 AND sent_at IS NULL",
                            [batch_id.into(), sent_by.clone().into()],
                        ))
.await?;
                    if claimed.rows_affected() == 0 {
                        let exists = txn
                            .one(Stmt::new("SELECT 1 AS ok FROM print_batches WHERE id = $1",
                                [batch_id.into()],
                            ))
.await?;
                        return Err(if exists.is_some() {
                            Error::conflict("that batch has already been marked sent")
                        } else {
                            Error::not_found(format!("print batch {batch_id}"))
                        });
                    }
                    let n = txn
                        .run(Stmt::new("UPDATE generated_letters SET status = 'sent', sent_at = now(), updated_at = now() \
                             WHERE status = 'pending' AND id IN (SELECT letter_id FROM print_batch_letters WHERE batch_id = $1)",
                            [batch_id.into()],
                        ))
.await?
                        .rows_affected()
                        .try_into()
                        .map_err(|_| Error::internal("sent count is out of range"))?;
                    AuditLogRepository::log(
                        txn,
                        "print_batch",
                        batch_id,
                        "sent",
                        None,
                        Some(serde_json::json!({ "letters": n, "sent_by": sent_by })),
                        &ctx,
                    )
                    .await?;
                    Ok(n)
                })
            })
.await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn display_name_handles_array_and_string_given_and_export_requires_person_client() {
        let p_arr = crate::upstream::Person {
            id: Uuid::new_v4(),
            data: serde_json::json!({ "name": [{ "given": "Sian", "family": "Davies" }] })
                .as_object()
                .cloned()
                .unwrap(),
        };
        assert_eq!(display_name(&p_arr), "Sian Davies");

        let p_no_given = crate::upstream::Person {
            id: Uuid::new_v4(),
            data: serde_json::json!({ "name": { "family": "Evans" } })
                .as_object()
                .cloned()
                .unwrap(),
        };
        assert_eq!(display_name(&p_no_given), "Evans");
        for (name, shown) in [
            (serde_json::json!({ "text": " Björk " }), "Björk"),
            (serde_json::json!([{ "text": "毛泽东" }]), "毛泽东"),
            (serde_json::json!("Teller"), "Teller"),
            (serde_json::json!({}), ""),
        ] {
            let p = crate::upstream::Person {
                id: Uuid::new_v4(),
                data: serde_json::json!({ "name": name })
                    .as_object()
                    .cloned()
                    .unwrap(),
            };
            assert_eq!(display_name(&p), shown);
        }

        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = PrintService::new(pool);
        assert!(matches!(
            svc.export_batch(10, "Clerk", &UserContext::system())
                .await
                .unwrap_err(),
            Error::Upstream(_)
        ));
    }
}
