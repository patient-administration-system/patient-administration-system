//! The communication profile when two records of one patient are merged (FND-78).
//!
//! One profile is left, and it keeps the needs of both. Where the two say different things the surviving record's word
//! stands, except that the stricter choice wins: letters only, from either, holds. What differed is kept on the profile,
//! which puts it on the list of needs to review, so that a person settles it with the patient.

use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt, Txn};
use crate::{Error, Result};
use jiff::Timestamp;
use patient_administration_system_domain::contact::merging::{Row, merged};
use serde_json::Value;
use uuid::Uuid;

async fn lock(txn: &Txn, person_id: Uuid) -> Result<Option<Row>> {
    let row = txn
        .one(Stmt::new(
            "SELECT to_jsonb(p) AS profile FROM patient_communication_profiles p WHERE p.person_id = $1 FOR UPDATE",
            [person_id.into()],
        ))
        .await?;
    row.map(|r| match r.col::<Value>("profile")? {
        Value::Object(row) => Ok(row),
        _ => Err(Error::internal("a profile that is not a row")),
    })
    .transpose()
}

/// Merge the retired record's profile into the surviving one's when both have one. When only the retired record has one,
/// nothing is done here: the caller moves it.
pub(crate) async fn merge_profiles(
    txn: &Txn,
    retired_id: Uuid,
    kept_id: Uuid,
    ctx: &UserContext,
) -> Result<()> {
    // In the order of the ids, so that two merges at once cannot wait for each other.
    let (retired, kept) = if retired_id < kept_id {
        let retired = lock(txn, retired_id).await?;
        (retired, lock(txn, kept_id).await?)
    } else {
        let kept = lock(txn, kept_id).await?;
        (lock(txn, retired_id).await?, kept)
    };
    let (Some(retired), Some(kept)) = (retired, kept) else {
        return Ok(());
    };
    let (mut profile, differ) = merged(&kept, &retired);
    let now = Value::from(Timestamp::now().to_string());
    if !differ.is_empty() {
        profile.insert("merged_at".to_string(), now.clone());
        profile.insert("merge_differences".to_string(), differ.clone().into());
    }
    profile.insert("updated_at".to_string(), now);
    profile.insert("updated_by".to_string(), "person-merge".into());
    txn.run(Stmt::new(
        "DELETE FROM patient_communication_profiles WHERE person_id = ANY($1)",
        [vec![retired_id, kept_id].into()],
    ))
    .await?;
    txn.run(Stmt::new(
        "INSERT INTO patient_communication_profiles \
         SELECT * FROM jsonb_populate_record(NULL::patient_communication_profiles, $1)",
        [Value::Object(profile.clone()).into()],
    ))
    .await?;
    AuditLogRepository::log(
        txn,
        "communication_profile",
        kept_id,
        "merge",
        Some(serde_json::json!({ "kept": kept, "retired": retired })),
        Some(serde_json::json!({ "profile": profile, "differences": differ })),
        ctx,
    )
    .await
}
