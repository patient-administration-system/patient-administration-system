//! Record holds and retention dispositions (OFH-3, FR-254).
//!
//! A **hold** says a patient's records must not be disposed of: an inquiry, a complaint, a claim. A patient may have
//! several at once, each released by itself, and one live hold is enough. A **disposition** is a person's recorded
//! decision to keep or dispose of one class of a patient's records up to a cutoff date; the database refuses any edit.
//!
//! **Nothing here deletes a record.** The retention periods and what disposal means are the controller's to set
//! (`governance/retention-schedule.md`). A disposal job, when there is one, must take its work from [`cleared`] and
//! nowhere else: that is the list a held patient is never on.

use jiff::Timestamp;
use serde_json::json;
use uuid::Uuid;

use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Row, Stmt, Transact, Txn};
use crate::error::{Error, Result};
use crate::paging::Rows;
use crate::validation::named_person;

pub use patient_administration_system_domain::retention::*;

const HOLD_COLS: &str =
    "id, person_id, reason, placed_by, placed_at, released_by, released_at, release_reason";
const DISPOSITION_COLS: &str =
    "id, person_id, record_class, decision, cutoff, reason, decided_by, decided_at";

fn hold_of(r: &Row) -> Result<RecordHold> {
    Ok(RecordHold {
        id: r.col("id")?,
        person_id: r.col("person_id")?,
        reason: r.col("reason")?,
        placed_by: r.col("placed_by")?,
        placed_at: r.col("placed_at")?,
        released_by: r.col("released_by")?,
        released_at: r.col("released_at")?,
        release_reason: r.col("release_reason")?,
    })
}

fn disposition_of(r: &Row) -> Result<Disposition> {
    Ok(Disposition {
        id: r.col("id")?,
        person_id: r.col("person_id")?,
        record_class: r.col::<String>("record_class")?.parse()?,
        decision: r.col::<String>("decision")?.parse()?,
        cutoff: r.col("cutoff")?,
        reason: r.col("reason")?,
        decided_by: r.col("decided_by")?,
        decided_at: r.col("decided_at")?,
    })
}

/// The signed-in person a change is recorded under. A caller with no identity is refused.
fn actor(ctx: &UserContext) -> Result<String> {
    // RCA-DECL-1: no identity is blank, which `named_person` refuses.
    Ok(named_person(
        ctx.user_id.as_deref().unwrap_or(""),
        "a caller with no identity cannot place or release a hold, or record a disposition",
    )?
    .to_string())
}

/// One lock per patient for holds and dispositions, held to the end of the transaction, so a hold placed while a
/// disposal is being decided is either seen by it or waits for it.
async fn lock(txn: &Txn, person: Uuid) -> Result<()> {
    txn.run(Stmt::new(
        "SELECT pg_advisory_xact_lock(hashtextextended('record-hold:' || $1, 0))",
        [person.to_string().into()],
    ))
    .await?;
    Ok(())
}

async fn held(txn: &Txn, person: Uuid) -> Result<bool> {
    Ok(txn
        .one(Stmt::new(
            "SELECT 1 AS ok FROM record_holds WHERE person_id = $1 AND released_at IS NULL LIMIT 1",
            [person.into()],
        ))
        .await?
        .is_some())
}

/// Place a hold on a patient's records. Audited.
pub async fn place(
    db: &Pool,
    person: Uuid,
    reason: &str,
    at: Timestamp,
    ctx: &UserContext,
) -> Result<RecordHold> {
    let (by, reason) = (actor(ctx)?, reason_of(reason)?);
    let txn = db.begin_txn().await?;
    lock(&txn, person).await?;
    let id = Uuid::new_v4();
    let row = txn
        .one(Stmt::new(
            format!(
                "INSERT INTO record_holds (id, person_id, reason, placed_by, placed_at) \
                 VALUES ($1, $2, $3, $4, $5) RETURNING {HOLD_COLS}"
            ),
            [
                id.into(),
                person.into(),
                reason.clone().into(),
                by.into(),
                at.into(),
            ],
        ))
        .await?
        .ok_or_else(|| Error::internal("the hold was not stored"))?;
    AuditLogRepository::log(
        &txn,
        "record_hold",
        id,
        "place",
        None,
        Some(json!({ "person_id": person, "reason": reason })),
        ctx,
    )
    .await?;
    txn.commit().await.map_err(Error::Database)?;
    hold_of(&row)
}

/// Release one hold, with the reason. Others on the same patient stay. A hold is released once. Audited.
pub async fn release(
    db: &Pool,
    id: Uuid,
    reason: &str,
    at: Timestamp,
    ctx: &UserContext,
) -> Result<RecordHold> {
    let (by, reason) = (actor(ctx)?, reason_of(reason)?);
    let txn = db.begin_txn().await?;
    let row = txn
        .one(Stmt::new(
            format!(
                "UPDATE record_holds SET released_by = $2, released_at = $3, release_reason = $4, updated_at = now() \
                 WHERE id = $1 AND released_at IS NULL RETURNING {HOLD_COLS}"
            ),
            [id.into(), by.into(), at.into(), reason.clone().into()],
        ))
        .await?
        .ok_or_else(|| Error::not_found(format!("live record hold {id}")))?;
    let hold = hold_of(&row)?;
    AuditLogRepository::log(
        &txn,
        "record_hold",
        id,
        "release",
        None,
        Some(json!({ "person_id": hold.person_id, "reason": reason })),
        ctx,
    )
    .await?;
    txn.commit().await.map_err(Error::Database)?;
    Ok(hold)
}

/// A patient's holds, live ones first, then the newest.
pub async fn holds_of<C: Conn>(db: &C, person: Uuid, rows: Rows) -> Result<Vec<RecordHold>> {
    db.all(Stmt::new(
        format!(
            "SELECT {HOLD_COLS} FROM record_holds WHERE person_id = $1 \
             ORDER BY (released_at IS NOT NULL), placed_at DESC, id LIMIT $2 OFFSET $3"
        ),
        [person.into(), rows.fetch()?.into(), rows.offset()?.into()],
    ))
    .await?
    .iter()
    .map(hold_of)
    .collect()
}

/// Every live hold, oldest first: what a records manager reviews.
pub async fn live_holds<C: Conn>(db: &C, rows: Rows) -> Result<Vec<RecordHold>> {
    db.all(Stmt::new(
        format!(
            "SELECT {HOLD_COLS} FROM record_holds WHERE released_at IS NULL \
             ORDER BY placed_at, id LIMIT $1 OFFSET $2"
        ),
        [rows.fetch()?.into(), rows.offset()?.into()],
    ))
    .await?
    .iter()
    .map(hold_of)
    .collect()
}

/// Record a decision. `dispose` is refused (a conflict) while the patient has a live hold; `keep` never is. The
/// cutoff may not be after today (UTC). Audited.
pub async fn decide(
    db: &Pool,
    person: Uuid,
    new: &NewDisposition,
    at: Timestamp,
    ctx: &UserContext,
) -> Result<Disposition> {
    let (by, reason) = (actor(ctx)?, reason_of(&new.reason)?);
    check_cutoff(new.cutoff, at)?;
    let txn = db.begin_txn().await?;
    lock(&txn, person).await?;
    if new.decision == Decision::Dispose && held(&txn, person).await? {
        return Err(Error::conflict(
            "the patient's records are on hold: release every hold before deciding to dispose of them",
        ));
    }
    let id = Uuid::new_v4();
    let row = txn
        .one(Stmt::new(
            format!(
                "INSERT INTO retention_dispositions ({DISPOSITION_COLS}) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING {DISPOSITION_COLS}"
            ),
            [
                id.into(),
                person.into(),
                new.record_class.as_str().into(),
                new.decision.as_str().into(),
                new.cutoff.into(),
                reason.into(),
                by.into(),
                at.into(),
            ],
        ))
        .await?
        .ok_or_else(|| Error::internal("the disposition was not stored"))?;
    AuditLogRepository::log(
        &txn,
        "retention_disposition",
        id,
        "decide",
        None,
        Some(json!({
            "person_id": person,
            "record_class": new.record_class,
            "decision": new.decision,
            "cutoff": new.cutoff.to_string(),
        })),
        ctx,
    )
    .await?;
    txn.commit().await.map_err(Error::Database)?;
    disposition_of(&row)
}

/// A patient's decisions, newest first.
pub async fn dispositions_of<C: Conn>(
    db: &C,
    person: Uuid,
    rows: Rows,
) -> Result<Vec<Disposition>> {
    db.all(Stmt::new(
        format!(
            "SELECT {DISPOSITION_COLS} FROM retention_dispositions WHERE person_id = $1 \
             ORDER BY decided_at DESC, id LIMIT $2 OFFSET $3"
        ),
        [person.into(), rows.fetch()?.into(), rows.offset()?.into()],
    ))
    .await?
    .iter()
    .map(disposition_of)
    .collect()
}

/// What may be disposed of now: for each patient and class whose **latest** decision is `dispose`, that decision,
/// unless the patient has a live hold (a hold placed after the decision counts). Oldest decision first. This is the
/// only list a disposal job may work from.
pub async fn cleared<C: Conn>(db: &C, rows: Rows) -> Result<Vec<Disposition>> {
    db.all(Stmt::new(
        format!(
            "SELECT {DISPOSITION_COLS} FROM ( \
                 SELECT DISTINCT ON (person_id, record_class) {DISPOSITION_COLS} FROM retention_dispositions \
                 ORDER BY person_id, record_class, decided_at DESC, id DESC) d \
             WHERE d.decision = 'dispose' \
               AND NOT EXISTS (SELECT 1 FROM record_holds h WHERE h.person_id = d.person_id AND h.released_at IS NULL) \
             ORDER BY decided_at, id LIMIT $1 OFFSET $2"
        ),
        [rows.fetch()?.into(), rows.offset()?.into()],
    ))
    .await?
    .iter()
    .map(disposition_of)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_with_no_identity_is_refused() {
        assert!(actor(&UserContext::default()).is_err());
    }
}
