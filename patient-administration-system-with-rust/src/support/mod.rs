//! Support flags that can only add help (CAP-10, NFR-11).
//!
//! A flag says "a person should phone this patient" or "refer this patient to a navigator". Nothing reads
//! a flag to change what a patient is offered: rebooking options, standby candidates, reminders and slots
//! are computed without looking at this table, and a schema guard test fails if any column anywhere
//! scores, ranks, penalises or suppresses contact. Resolving a flag needs a named person and an outcome.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::{Error, Result};

crate::string_enum! {
    /// What kind of support a flag asks for.
    pub enum SupportKind {
        NeedsSupportCall = "needs_support_call",
        NavigatorReferral = "navigator_referral",
    }
}
crate::string_enum! {
    /// What happened when a person acted on a support flag.
    pub enum SupportOutcome {
        Helped = "helped",
        NoAnswer = "no_answer",
        DeclinedHelp = "declined_help",
        NotNeeded = "not_needed",
    }
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct SupportFlag {
    pub id: Uuid,
    pub person_id: Uuid,
    #[schema(required = true)]
    pub appointment_id: Option<Uuid>,
    pub kind: SupportKind,
    #[schema(required = true)]
    pub reason_code: Option<String>,
    pub created_by: String,
    pub created_at: Timestamp,
}

pub struct SupportService {
    db: Pool,
}

impl SupportService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }

    pub async fn add(
        &self,
        person_id: Uuid,
        kind: &str,
        appointment_id: Option<Uuid>,
        reason_code: Option<&str>,
        created_by: &str,
        ctx: &UserContext,
    ) -> Result<Uuid> {
        let kind: SupportKind = kind.parse().map_err(|_| {
            Error::validation(format!(
                "kind must be one of {}",
                SupportKind::NAMES.join(", ")
            ))
        })?;
        let created_by = crate::validation::named_person(
            created_by,
            "a support flag names who raised it (created_by)",
        )?;
        check_reason_code(reason_code)?;
        let id = Uuid::new_v4();
        let txn = self.db.begin_txn().await?;
        txn
            .run(Stmt::new("INSERT INTO support_flags (id, person_id, appointment_id, kind, reason_code, created_by) \
                 VALUES ($1,$2,$3,$4,$5,$6)",
                [
                    id.into(),
                    person_id.into(),
                    appointment_id.into(),
                    kind.as_str().into(),
                    reason_code.map(String::from).into(),
                    created_by.into(),
                ],
            ))
.await?;
        AuditLogRepository::log_with(
            &txn,
            "support_flag",
            id,
            "raised",
            None,
            Some(serde_json::json!({ "kind": kind.as_str(), "appointment_id": appointment_id })),
            reason_code,
            None,
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok(id)
    }

    /// Open flags, oldest first.
    pub async fn open(&self, rows: impl Into<crate::paging::Rows>) -> Result<Vec<SupportFlag>> {
        let rows = rows.into();
        let rows = self
            .db
            .all(Stmt::new(
                "SELECT id, person_id, appointment_id, kind, reason_code, created_by, created_at \
                 FROM support_flags WHERE resolved_at IS NULL ORDER BY created_at, id LIMIT $1 OFFSET $2",
                [rows.fetch()?.into(), rows.offset()?.into()],
            ))
            .await?;
        rows.iter()
            .map(|r| {
                Ok(SupportFlag {
                    id: r.col("id")?,
                    person_id: r.col("person_id")?,
                    appointment_id: r.col("appointment_id")?,
                    kind: r.col::<String>("kind")?.parse()?,
                    reason_code: r.col("reason_code")?,
                    created_by: r.col("created_by")?,
                    created_at: r.col("created_at")?,
                })
            })
            .collect()
    }

    /// A named person records the outcome. Refused for an invalid outcome, no name, or a flag not open.
    pub async fn resolve(
        &self,
        id: Uuid,
        outcome: &str,
        resolved_by: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        let outcome: SupportOutcome = outcome.parse().map_err(|_| {
            Error::validation(format!(
                "outcome must be one of {}",
                SupportOutcome::NAMES.join(", ")
            ))
        })?;
        let resolved_by = crate::validation::named_person(
            resolved_by,
            "a flag is resolved by a named person (resolved_by)",
        )?;
        let txn = self.db.begin_txn().await?;
        let r = txn
            .run(Stmt::new(
                "UPDATE support_flags SET resolved_at = now(), resolved_by = $3, outcome = $2 \
                 WHERE id = $1 AND resolved_at IS NULL",
                [id.into(), outcome.as_str().into(), resolved_by.into()],
            ))
            .await?;
        if r.rows_affected() == 0 {
            return Err(Error::conflict("that support flag is not open"));
        }
        AuditLogRepository::log_with(
            &txn,
            "support_flag",
            id,
            "resolved",
            None,
            Some(serde_json::json!({ "outcome": outcome.as_str(), "resolved_by": resolved_by })),
            Some(outcome.as_str()),
            None,
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok(())
    }
}

/// A reason is a short snake_case code (1 to 60 characters of `a`-`z` and `_`), never free text, so a flag
/// cannot carry clinical detail (NFR-11).
fn check_reason_code(reason_code: Option<&str>) -> Result<()> {
    match reason_code {
        Some(r)
            if r.is_empty()
                || r.len() > 60
                || !r.chars().all(|c| c.is_ascii_lowercase() || c == '_') =>
        {
            Err(Error::validation(
                "reason_code is a short snake_case code, not free text",
            ))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod reason_code_tests {
    use super::check_reason_code;

    #[test]
    fn test_a_reason_is_optional_and_a_short_snake_case_code() {
        assert!(check_reason_code(None).is_ok());
        assert!(check_reason_code(Some("anxiety")).is_ok());
        assert!(check_reason_code(Some("needs_a_quiet_room")).is_ok());
        assert!(
            check_reason_code(Some(&"a".repeat(60))).is_ok(),
            "60 is the longest"
        );
    }

    /// Each refusal on its own (QUAL-18: the weekly mutants turned `||` into `&&` and moved the 60).
    #[test]
    fn test_an_empty_long_or_free_text_reason_is_refused() {
        assert!(check_reason_code(Some("")).is_err(), "empty");
        assert!(
            check_reason_code(Some(&"a".repeat(61))).is_err(),
            "61 characters"
        );
        assert!(check_reason_code(Some("Low mood")).is_err(), "free text");
        assert!(check_reason_code(Some("anxiety2")).is_err(), "a digit");
    }
}
