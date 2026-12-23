//! Reasonable adjustments as a coded record (NEW-6).
//!
//! A named person records an adjustment a patient needs (large print, step-free access, a quiet room, a
//! longer appointment) from a fixed catalogue, with an optional short note and a review date. Staff see the
//! live adjustments when they book, and the same record is a FHIR `Flag`, shaped like the NHS England
//! Reasonable Adjustment Digital Flag (DAPB4019). The codes are the PAS's own under [`CODE_SYSTEM`]: the
//! national flag's SNOMED CT codes are not published in a form this repository could check, so the mapping
//! is left to the code system rather than guessed. An adjustment informs staff only; it never changes what
//! is offered (NFR-11).

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Row, Stmt, Transact};
use jiff::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::validation::named_person;
use crate::{Error, Result};

pub use patient_administration_system_domain::adjustments::*;

const COLS: &str = "id, person_id, category, code, note, review_by, recorded_by, recorded_at, ended_by, ended_at, updated_at";

fn from_row(r: &Row) -> Result<Adjustment> {
    let code: String = r.col("code")?;
    let display = lookup(&code).map_or_else(|| code.clone(), |(_, d)| d.to_string());
    let mut a = Adjustment {
        id: r.col("id")?,
        person_id: r.col("person_id")?,
        category: r.col("category")?,
        code,
        display,
        note: r.col("note")?,
        review_by: r.col("review_by")?,
        recorded_by: r.col("recorded_by")?,
        recorded_at: r.col("recorded_at")?,
        ended_by: r.col("ended_by")?,
        ended_at: r.col("ended_at")?,
        updated_at: r.col("updated_at")?,
        fhir: Value::Null,
    };
    a.fhir = to_flag(&a);
    Ok(a)
}

pub struct AdjustmentService {
    db: Pool,
}

impl AdjustmentService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }

    /// Record an adjustment for a patient. A named person; audited. The same code twice while the first is
    /// live is a conflict.
    pub async fn record(
        &self,
        person_id: Uuid,
        new: &NewAdjustment<'_>,
        at: Timestamp,
        ctx: &UserContext,
    ) -> Result<Adjustment> {
        let CheckedAdjustment {
            category,
            code,
            note,
            review_by,
            recorded_by: by,
        } = new.check(at)?;
        let id = Uuid::new_v4();
        let txn = self.db.begin_txn().await?;
        let row = txn
            .one(Stmt::new(format!(
                    "INSERT INTO reasonable_adjustments (id, person_id, category, code, note, review_by, recorded_by, recorded_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
                     ON CONFLICT (person_id, code) WHERE ended_at IS NULL DO NOTHING RETURNING {COLS}"
                ),
                [
                    id.into(),
                    person_id.into(),
                    category.into(),
                    code.into(),
                    note.into(),
                    review_by.into(),
                    by.into(),
                    at.into(),
                ],
            ))
.await?;
        let Some(row) = row else {
            return Err(Error::conflict(format!(
                "the patient already has a live {code} adjustment"
            )));
        };
        let adjustment = from_row(&row)?;
        AuditLogRepository::log(
            &txn,
            "reasonable_adjustment",
            id,
            "record",
            None,
            Some(json!({ "person_id": person_id, "code": code, "recorded_by": by })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok(adjustment)
    }

    /// End a live adjustment (the need has gone, or was recorded in error). A named person; audited.
    pub async fn end(
        &self,
        id: Uuid,
        ended_by: &str,
        at: Timestamp,
        ctx: &UserContext,
    ) -> Result<()> {
        let by = named_person(
            ended_by,
            "ended_by: the person ending the adjustment is required",
        )?;
        let txn = self.db.begin_txn().await?;
        let done = txn
            .run(Stmt::new("UPDATE reasonable_adjustments SET ended_by = $2, ended_at = $3, updated_at = now() WHERE id = $1 AND ended_at IS NULL",
                [id.into(), by.into(), at.into()],
            ))
.await?;
        if done.rows_affected() != 1 {
            return Err(Error::not_found(format!("live adjustment {id}")));
        }
        AuditLogRepository::log(
            &txn,
            "reasonable_adjustment",
            id,
            "end",
            None,
            Some(json!({ "ended_by": by })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)
    }

    /// The live adjustments of the patients of these appointments, for a schedule view: `(appointment_id,
    /// code)` pairs, at most 500 appointments. Read-only.
    pub async fn live_for_appointments(&self, ids: &[Uuid]) -> Result<Vec<(Uuid, String)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = ids.iter().take(500).copied().collect();
        let rows = self
            .db
            .all(Stmt::new(
                "SELECT a.id AS appointment_id, r.code FROM appointments a \
                 JOIN reasonable_adjustments r ON r.person_id = a.person_id AND r.ended_at IS NULL \
                 WHERE a.id = ANY($1) ORDER BY a.id, r.category, r.code",
                [ids.into()],
            ))
            .await?;
        rows.iter()
            .map(|r| Ok((r.col("appointment_id")?, r.col("code")?)))
            .collect()
    }

    /// A patient's adjustments, live ones first then ended ones when `include_ended`, newest first.
    pub async fn for_patient(
        &self,
        person_id: Uuid,
        include_ended: bool,
        rows: impl Into<crate::paging::Rows>,
    ) -> Result<Vec<Adjustment>> {
        let rows = rows.into();
        let rows = self
            .db
            .all(Stmt::new(
                format!(
                    "SELECT {COLS} FROM reasonable_adjustments \
                     WHERE person_id = $1 AND ($2 OR ended_at IS NULL) \
                     ORDER BY (ended_at IS NOT NULL), recorded_at DESC, id LIMIT $3 OFFSET $4"
                ),
                [
                    person_id.into(),
                    include_ended.into(),
                    rows.fetch()?.into(),
                    rows.offset()?.into(),
                ],
            ))
            .await?;
        rows.iter().map(from_row).collect()
    }

    /// Every patient's adjustments that changed in `[since, before)`, oldest change first (ties by id), for a
    /// system that polls (TSC-6). Ended ones are included: their `ended_at` says so.
    pub async fn changed(
        &self,
        window: crate::paging::Window,
        rows: crate::paging::Rows,
    ) -> Result<Vec<Adjustment>> {
        let rows = self
            .db
            .all(Stmt::new(
                format!(
                    "SELECT {COLS} FROM reasonable_adjustments WHERE updated_at >= $1 AND ($5::uuid IS NULL OR (updated_at, id) > ($1, $5)) \
                     AND ($2::timestamptz IS NULL OR updated_at < $2) ORDER BY updated_at, id LIMIT $3 OFFSET $4"
                ),
                [
                    window.since.into(),
                    window.before.into(),
                    rows.fetch()?.into(),
                    rows.offset()?.into(), window.after.into(),
                ],
            ))
            .await?;
        rows.iter().map(from_row).collect()
    }
}
