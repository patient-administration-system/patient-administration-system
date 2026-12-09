//! Export jobs (OFH-9, OEMR-7): a large export is queued, built in the background, kept encrypted, and expires.
//!
//! - **Queued.** A request records a job and returns at once; the §exports§ background job builds it, one job at a
//!   time across replicas, and a client polls for the result.
//! - **Encrypted.** Each file is sealed with AES-256-GCM (§aws-lc-rs§) under a key derived from §PAS_EXPORT_KEY§, with
//!   the job and file named in the associated data, so a file cannot be moved to another job or swapped with
//!   another file of the same job. Without the key no export is taken: there is no plaintext fallback.
//! - **Expires.** A finished job's files are deleted §PAS_EXPORT_HOURS§ (default 24, at most 168) after it finished;
//!   the job row stays as the record that it happened.
//! - **Logged.** The request, every download, a cancellation and the expiry are written to the audit log.
//!
//! The key protects the copies the database holds (and its backups); it is not end-to-end: the PAS decrypts a
//! file to send it, over TLS, to the client that asked for it.

pub mod fhir_bulk;

use hmac::{Hmac, KeyInit, Mac};
use jiff::Timestamp;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use crate::{Error, Result};

/// The audit entity for export jobs.
pub const ENTITY: &str = "export_job";

/// Where a job stands, as §export_jobs.status§ stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Expired,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
            Status::Expired => "expired",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "queued" => Status::Queued,
            "running" => Status::Running,
            "done" => Status::Done,
            "failed" => Status::Failed,
            "cancelled" => Status::Cancelled,
            "expired" => Status::Expired,
            other => return Err(Error::internal(format!("unknown export status {other}"))),
        })
    }
}

/// The keys derived from §PAS_EXPORT_KEY§ (32 bytes, base64): one seals files, one makes pseudonyms. Kept apart so a
/// pseudonym says nothing about the file key.
#[derive(Clone)]
pub struct Keys {
    file: [u8; 32],
    pseudonym: [u8; 32],
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keys(..)")
    }
}

fn derive(master: &[u8], label: &str) -> Result<[u8; 32]> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(master)
        .map_err(|e| Error::internal(format!("export key: {e}")))?;
    mac.update(label.as_bytes());
    Ok(mac.finalize().into_bytes().into())
}

impl Keys {
    /// From a 32-byte master key.
    pub fn from_master(master: &[u8]) -> Result<Self> {
        if master.len() != 32 {
            return Err(Error::config(
                "PAS_EXPORT_KEY must be 32 bytes, base64-encoded".to_string(),
            ));
        }
        Ok(Self {
            file: derive(master, "pas export file key v1")?,
            pseudonym: derive(master, "pas export pseudonym v1")?,
        })
    }

    /// From §PAS_EXPORT_KEY§; an error when it is unset or unusable, so no export is taken without one.
    pub fn from_env() -> Result<Self> {
        use base64::Engine;
        let Some(text) = crate::config::env::text("PAS_EXPORT_KEY") else {
            return Err(Error::config(
                "bulk export is not configured: PAS_EXPORT_KEY is not set".to_string(),
            ));
        };
        let master = base64::engine::general_purpose::STANDARD
            .decode(text.trim())
            .map_err(|_| Error::config("PAS_EXPORT_KEY is not base64".to_string()))?;
        Self::from_master(&master)
    }

    /// The pseudonym for a person in exports under this key: stable across exports, not reversible without the
    /// key, and different under another key.
    pub fn pseudonym(&self, person: Uuid) -> Result<String> {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.pseudonym)
            .map_err(|e| Error::internal(format!("pseudonym key: {e}")))?;
        mac.update(person.as_bytes());
        Ok(hex(&mac.finalize().into_bytes()))
    }

    fn aead(&self) -> Result<aws_lc_rs::aead::LessSafeKey> {
        let key = aws_lc_rs::aead::UnboundKey::new(&aws_lc_rs::aead::AES_256_GCM, &self.file)
            .map_err(|_| Error::internal("export file key".to_string()))?;
        Ok(aws_lc_rs::aead::LessSafeKey::new(key))
    }

    /// Seal §plain§ for file §seq§ of job §job§: a fresh random nonce, and the ciphertext with its tag.
    pub fn seal(&self, job: Uuid, seq: i32, plain: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
        let mut nonce = [0u8; 12];
        aws_lc_rs::rand::fill(&mut nonce)
            .map_err(|_| Error::internal("random nonce".to_string()))?;
        let mut data = plain.to_vec();
        self.aead()?
            .seal_in_place_append_tag(
                aws_lc_rs::aead::Nonce::assume_unique_for_key(nonce),
                aws_lc_rs::aead::Aad::from(aad(job, seq)),
                &mut data,
            )
            .map_err(|_| Error::internal("export file could not be sealed".to_string()))?;
        Ok((nonce.to_vec(), data))
    }

    /// Open what [§Keys::seal§] made; an error if it was altered, moved, or sealed under another key.
    pub fn open(&self, job: Uuid, seq: i32, nonce: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        let nonce: [u8; 12] = nonce
            .try_into()
            .map_err(|_| Error::internal("export file nonce".to_string()))?;
        let mut data = sealed.to_vec();
        let plain = self
            .aead()?
            .open_in_place(
                aws_lc_rs::aead::Nonce::assume_unique_for_key(nonce),
                aws_lc_rs::aead::Aad::from(aad(job, seq)),
                &mut data,
            )
            .map_err(|_| Error::internal("export file could not be opened".to_string()))?;
        Ok(plain.to_vec())
    }
}

fn aad(job: Uuid, seq: i32) -> Vec<u8> {
    format!("pas-export:{job}:{seq}").into_bytes()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The SHA-256 of a file's plain content, as lowercase hex.
pub fn digest(plain: &[u8]) -> String {
    hex(&Sha256::digest(plain))
}

/// How long a finished export is kept, from §PAS_EXPORT_HOURS§.
pub fn keep_hours() -> Result<i64> {
    Ok(crate::config::env::int("PAS_EXPORT_HOURS")?)
}

/// One export job, as the status route reads it.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: Uuid,
    pub kind: String,
    pub requested_by: String,
    pub request: String,
    pub params: Value,
    pub status: Status,
    pub progress: i64,
    pub requested_at: Timestamp,
    pub transaction_time: Timestamp,
    pub expires_at: Option<Timestamp>,
}

/// One sealed file of a job.
#[derive(Debug, Clone)]
pub struct FileInfo {
    pub seq: i32,
    pub resource_type: String,
    pub count: i64,
}

const JOB_COLUMNS: &str = "id, kind, requested_by, request, params, status, progress, requested_at, transaction_time, expires_at";

fn job_of(r: &crate::db::sql::Row) -> Result<Job> {
    let status: String = r.col("status")?;
    Ok(Job {
        id: r.col("id")?,
        kind: r.col("kind")?,
        requested_by: r.col("requested_by")?,
        request: r.col("request")?,
        params: r.col("params")?,
        status: Status::parse(&status)?,
        progress: r.col("progress")?,
        requested_at: r.col("requested_at")?,
        transaction_time: r.col("transaction_time")?,
        expires_at: r.col("expires_at")?,
    })
}

/// Queue a job and log the request, in one transaction. §transaction_time§ is the request's time: the export holds
/// what had changed by then.
pub async fn queue(
    db: &Pool,
    kind: &str,
    request: &str,
    params: Value,
    ctx: &UserContext,
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let requested_by = ctx.user_id.clone().unwrap_or_else(|| "unknown".to_string());
    let (kind, request, ctx) = (kind.to_string(), request.to_string(), ctx.clone());
    db.in_txn(|txn| {
        Box::pin(async move {
            txn.run(Stmt::new(
                "INSERT INTO export_jobs (id, kind, requested_by, request, params, status, requested_at, transaction_time) \
                 VALUES ($1, $2, $3, $4, $5, 'queued', now(), now())",
                [id.into(), kind.clone().into(), requested_by.into(), request.into(), params.clone().into()],
            ))
            .await?;
            AuditLogRepository::log(txn, ENTITY, id, "export", None, Some(json!({ "kind": kind, "params": params })), &ctx)
                .await
        })
    })
    .await?;
    Ok(id)
}

/// The job §id§, if it exists.
pub async fn find<C: Conn>(db: &C, id: Uuid) -> Result<Option<Job>> {
    db.one(Stmt::new(
        format!("SELECT {JOB_COLUMNS} FROM export_jobs WHERE id = $1"),
        [id.into()],
    ))
    .await?
    .as_ref()
    .map(job_of)
    .transpose()
}

/// A job's files, in order.
pub async fn files<C: Conn>(db: &C, job: Uuid) -> Result<Vec<FileInfo>> {
    db.all(Stmt::new(
        "SELECT seq, resource_type, count FROM export_files WHERE job_id = $1 ORDER BY seq",
        [job.into()],
    ))
    .await?
    .iter()
    .map(|r| {
        Ok(FileInfo {
            seq: r.col("seq")?,
            resource_type: r.col("resource_type")?,
            count: r.col("count")?,
        })
    })
    .collect()
}

/// File §seq§ of a finished, unexpired job, opened and checked against its digest, with the download logged.
pub async fn download(
    db: &Pool,
    keys: &Keys,
    job: Uuid,
    seq: i32,
    ctx: &UserContext,
) -> Result<Vec<u8>> {
    let row = db
        .one(Stmt::new(
            "SELECT f.nonce, f.sealed, f.sha256, f.resource_type, f.count FROM export_files f \
             JOIN export_jobs j ON j.id = f.job_id \
             WHERE f.job_id = $1 AND f.seq = $2 AND j.status = 'done' AND j.expires_at > now()",
            [job.into(), seq.into()],
        ))
        .await?
        .ok_or_else(|| Error::not_found(format!("export file {job}/{seq}")))?;
    let nonce: Vec<u8> = row.col("nonce")?;
    let sealed: Vec<u8> = row.col("sealed")?;
    let sha: String = row.col("sha256")?;
    let plain = keys.open(job, seq, &nonce, &sealed)?;
    if digest(&plain) != sha {
        return Err(Error::internal(
            "export file does not match its digest".to_string(),
        ));
    }
    let resource_type: String = row.col("resource_type")?;
    let count: i64 = row.col("count")?;
    AuditLogRepository::log(
        db,
        ENTITY,
        job,
        "export",
        None,
        Some(json!({ "download": seq, "resource_type": resource_type, "count": count, "sha256": sha })),
        ctx,
    )
    .await?;
    Ok(plain)
}

/// Cancel a job that is queued, running or done: its files are deleted at once, and the cancellation logged.
/// §false§ when there was nothing to cancel.
pub async fn cancel(db: &Pool, job: Uuid, ctx: &UserContext) -> Result<bool> {
    let ctx = ctx.clone();
    db.in_txn(|txn| {
        Box::pin(async move {
            let changed = txn
                .one(Stmt::new(
                    "UPDATE export_jobs SET status = 'cancelled', finished_at = coalesce(finished_at, now()), expires_at = NULL \
                     WHERE id = $1 AND status IN ('queued','running','done') RETURNING id",
                    [job.into()],
                ))
                .await?
                .is_some();
            if changed {
                txn.run(Stmt::new("DELETE FROM export_files WHERE job_id = $1", [job.into()])).await?;
                AuditLogRepository::log(txn, ENTITY, job, "cancel", None, None, &ctx).await?;
            }
            Ok(changed)
        })
    })
    .await
}

/// Delete the files of every job past its expiry, mark the jobs expired and log each. Returns how many.
pub async fn expire(db: &Pool, now: Timestamp) -> Result<usize> {
    db.in_txn(|txn| {
        Box::pin(async move {
            let ids: Vec<Uuid> = txn
                .all(Stmt::new(
                    "UPDATE export_jobs SET status = 'expired' WHERE status = 'done' AND expires_at <= $1 RETURNING id",
                    [now.into()],
                ))
                .await?
                .iter()
                .map(|r| r.col("id"))
                .collect::<Result<_>>()?;
            if !ids.is_empty() {
                txn.run(Stmt::new(
                    "DELETE FROM export_files WHERE job_id = ANY($1)",
                    [ids.clone().into()],
                ))
                .await?;
                for id in &ids {
                    AuditLogRepository::log(txn, ENTITY, *id, "expire", None, None, &UserContext::system()).await?;
                }
            }
            Ok(ids.len())
        })
    })
    .await
}

/// Take the oldest queued job, or a running one whose worker died (no progress for [§STALL§]), and build it.
/// Returns whether there was one. A failure is recorded on the job with no detail (the detail is logged).
pub async fn run_next(db: &Pool, keys: &Keys) -> Result<bool> {
    let Some(row) = db
        .one(Stmt::text(
            "UPDATE export_jobs SET status = 'running', started_at = now(), touched_at = now(), progress = 0 \
             WHERE id = (SELECT id FROM export_jobs \
                         WHERE status = 'queued' OR (status = 'running' AND touched_at < now() - interval '10 minutes') \
                         ORDER BY requested_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING id, kind, requested_by, request, params, status, progress, requested_at, transaction_time, expires_at",
        ))
        .await?
    else {
        return Ok(false);
    };
    let job = job_of(&row)?;
    // A job started again after a crash starts clean.
    db.run(Stmt::new(
        "DELETE FROM export_files WHERE job_id = $1",
        [job.id.into()],
    ))
    .await?;
    let built = match job.kind.as_str() {
        fhir_bulk::KIND => fhir_bulk::build(db, keys, &job).await,
        other => Err(Error::internal(format!("unknown export kind {other}"))),
    };
    match built {
        Ok(()) => {
            let hours = keep_hours()?;
            db.run(Stmt::new(
                "UPDATE export_jobs SET status = 'done', finished_at = now(), \
                   expires_at = now() + make_interval(hours => $2::int) \
                 WHERE id = $1 AND status = 'running'",
                [job.id.into(), hours.into()],
            ))
            .await?;
        }
        Err(Error::Conflict(_)) => {} // cancelled while it ran: the cancellation already deleted its files
        Err(e) => {
            tracing::error!(target: "pas::exports", job = %job.id, "export failed: {e}");
            db.run(Stmt::new(
                "UPDATE export_jobs SET status = 'failed', finished_at = now() WHERE id = $1 AND status = 'running'",
                [job.id.into()],
            ))
            .await?;
            db.run(Stmt::new(
                "DELETE FROM export_files WHERE job_id = $1",
                [job.id.into()],
            ))
            .await?;
        }
    }
    Ok(true)
}

/// Store one sealed file of a running job and move its progress on. A §Conflict§ when the job is no longer running
/// (cancelled), so the builder stops.
pub async fn add_file(
    db: &Pool,
    keys: &Keys,
    job: Uuid,
    seq: i32,
    resource_type: &str,
    count: i64,
    plain: &[u8],
) -> Result<()> {
    let (nonce, sealed) = keys.seal(job, seq, plain)?;
    let sha = digest(plain);
    let resource_type = resource_type.to_string();
    db.in_txn(|txn| {
        Box::pin(async move {
            let running = txn
                .one(Stmt::new(
                    "UPDATE export_jobs SET progress = progress + $2, touched_at = now() \
                     WHERE id = $1 AND status = 'running' RETURNING id",
                    [job.into(), count.into()],
                ))
                .await?
                .is_some();
            if !running {
                return Err(Error::Conflict(format!("export {job} is no longer running")));
            }
            txn.run(Stmt::new(
                "INSERT INTO export_files (job_id, seq, resource_type, count, sha256, nonce, sealed) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
                [job.into(), seq.into(), resource_type.into(), count.into(), sha.into(), nonce.into(), sealed.into()],
            ))
            .await
            .map(|_| ())
        })
    })
    .await
}

/// One tick of the background job: expire what is due, then build the next queued export.
pub async fn tick(db: &Pool) -> Result<()> {
    expire(db, Timestamp::now()).await?;
    // With no key there is nothing to build; requests are refused before they are queued.
    let Ok(keys) = Keys::from_env() else {
        return Ok(());
    };
    while run_next(db, &keys).await? {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Keys {
        Keys::from_master(&[7u8; 32]).unwrap()
    }

    #[test]
    fn a_sealed_file_opens_only_for_its_own_job_and_place() {
        let k = keys();
        let job = Uuid::new_v4();
        let (nonce, sealed) = k.seal(job, 1, b"{\"resourceType\":\"Slot\"}\n").unwrap();
        assert!(
            !sealed.windows(4).any(|w| w == b"Slot"),
            "the plain text is visible"
        );
        assert_eq!(
            k.open(job, 1, &nonce, &sealed).unwrap(),
            b"{\"resourceType\":\"Slot\"}\n"
        );
        assert!(
            k.open(job, 2, &nonce, &sealed).is_err(),
            "moved within the job"
        );
        assert!(
            k.open(Uuid::new_v4(), 1, &nonce, &sealed).is_err(),
            "moved to another job"
        );
        let mut altered = sealed.clone();
        altered[0] ^= 1;
        assert!(k.open(job, 1, &nonce, &altered).is_err(), "altered");
        let other = Keys::from_master(&[8u8; 32]).unwrap();
        assert!(other.open(job, 1, &nonce, &sealed).is_err(), "another key");
    }

    #[test]
    fn two_seals_of_the_same_file_differ() {
        let k = keys();
        let job = Uuid::new_v4();
        assert_ne!(k.seal(job, 1, b"x").unwrap(), k.seal(job, 1, b"x").unwrap());
    }

    #[test]
    fn a_pseudonym_is_stable_under_one_key_and_hides_the_person() {
        let k = keys();
        let p = Uuid::new_v4();
        let a = k.pseudonym(p).unwrap();
        assert_eq!(a, k.pseudonym(p).unwrap());
        assert_eq!(a.len(), 64);
        assert!(!a.contains(&p.simple().to_string()));
        assert_ne!(a, k.pseudonym(Uuid::new_v4()).unwrap());
        assert_ne!(
            a,
            Keys::from_master(&[8u8; 32]).unwrap().pseudonym(p).unwrap()
        );
    }

    #[test]
    fn a_key_that_is_not_32_bytes_is_refused() {
        assert!(Keys::from_master(&[1u8; 16]).is_err());
        assert!(Keys::from_master(&[1u8; 33]).is_err());
    }
}
