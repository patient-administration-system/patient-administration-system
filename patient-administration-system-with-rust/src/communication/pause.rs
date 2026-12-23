//! One switch that stops every outgoing message to patients (FR-248).
//!
//! An incident may need every text, WhatsApp message, email and portal message stopped at once: a template
//! went out with the wrong words, a list was wrong, a carrier account is compromised. Switching off each job
//! takes a restart and misses a message a member of staff sends by hand. This is one row in the database:
//! while it is there, [`super::CommunicationService`] refuses every send except a printed letter, and the
//! reminder, ladder and waiting-list-offer jobs do nothing and try again after the pause is lifted. Every
//! server process reads the same row, so no restart is needed and none is missed.

use jiff::Timestamp;
use serde::Serialize;

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt};
use crate::error::{Error, Result};

/// The longest reason that is kept.
pub const MAX_REASON_CHARS: usize = 500;

/// A pause that is in force.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pause {
    pub paused_at: Timestamp,
    pub paused_by: String,
    pub reason: String,
}

/// The pause in force, if there is one.
pub async fn current<C: Conn>(conn: &C) -> Result<Option<Pause>> {
    let row = conn
        .one(Stmt::text(
            "SELECT paused_at, paused_by, reason FROM messaging_pause",
        ))
        .await?;
    match row {
        None => Ok(None),
        Some(r) => Ok(Some(Pause {
            paused_at: r.col("paused_at")?,
            paused_by: r.col("paused_by")?,
            reason: r.col("reason")?,
        })),
    }
}

/// Whether messages are paused.
pub async fn is_paused<C: Conn>(conn: &C) -> Result<bool> {
    Ok(current(conn).await?.is_some())
}

/// Pause every outgoing message. Pausing twice keeps the first pause: who first stopped the messages and when
/// is the fact an incident record needs. Returns the pause in force and whether this call started it.
pub async fn pause<C: Conn>(conn: &C, by: &str, reason: &str) -> Result<(Pause, bool)> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(Error::validation("a reason is needed to pause messages"));
    }
    if reason.chars().count() > MAX_REASON_CHARS {
        return Err(Error::validation(format!(
            "the reason is longer than {MAX_REASON_CHARS} characters"
        )));
    }
    let by = by.trim();
    if by.is_empty() {
        return Err(Error::validation(
            "messages cannot be paused by a caller with no identity",
        ));
    }
    let started = conn
        .one(Stmt::new(
            "INSERT INTO messaging_pause (paused_by, reason) VALUES ($1, $2) \
             ON CONFLICT (only_one) DO NOTHING RETURNING 1 AS started",
            [by.into(), reason.into()],
        ))
        .await?
        .is_some();
    let now = current(conn)
        .await?
        .ok_or_else(|| Error::internal("the pause was lifted while it was being set"))?;
    Ok((now, started))
}

/// Lift the pause. Returns the pause that was lifted, or `None` when messages were not paused.
pub async fn resume<C: Conn>(conn: &C) -> Result<Option<Pause>> {
    let row = conn
        .one(Stmt::text(
            "DELETE FROM messaging_pause RETURNING paused_at, paused_by, reason",
        ))
        .await?;
    match row {
        None => Ok(None),
        Some(r) => Ok(Some(Pause {
            paused_at: r.col("paused_at")?,
            paused_by: r.col("paused_by")?,
            reason: r.col("reason")?,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_pause_needs_a_reason_that_fits_and_a_person() {
        // Refused before the database is asked: this pool answers nothing.
        let db = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        db.close().await;
        let long = "x".repeat(MAX_REASON_CHARS + 1);
        for (by, reason, why) in [
            ("Dr A", " ", "a reason is needed"),
            ("Dr A", long.as_str(), "longer than"),
            (" ", "wrong wording", "no identity"),
        ] {
            let e = pause(&db, by, reason).await.unwrap_err();
            assert!(e.to_string().contains(why), "{e}");
        }
    }
}
