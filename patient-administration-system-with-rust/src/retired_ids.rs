//! The numbers a person had before their records were merged (FND-159).
//!
//! A merge moves every row that names the retired record, except those of the audit log, which are never rewritten. Whoever
//! reads the audit log for a person asks for these numbers as well as their own.

use uuid::Uuid;

use crate::Result;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt, Txn};

/// Note that `src` is now `dst`, and so is each record that was merged into `src` before.
pub async fn follow(txn: &Txn, src: Uuid, dst: Uuid) -> Result<()> {
    // The record kept is not a retired one, even if it was once.
    txn.run(Stmt::new(
        "DELETE FROM person_retired_ids WHERE retired_id = $1",
        [dst.into()],
    ))
    .await?;
    txn.run(Stmt::new(
        "UPDATE person_retired_ids SET person_id = $1 WHERE person_id = $2",
        [dst.into(), src.into()],
    ))
    .await?;
    txn.run(Stmt::new(
        "INSERT INTO person_retired_ids (retired_id, person_id) VALUES ($2, $1) \
         ON CONFLICT (retired_id) DO UPDATE SET person_id = $1, merged_at = now()",
        [dst.into(), src.into()],
    ))
    .await?;
    Ok(())
}

/// Every number of `person`: their own, and those of the records merged into it.
pub async fn all_of<C: Conn>(conn: &C, person: Uuid) -> Result<Vec<Uuid>> {
    let mut ids = vec![person];
    for row in conn
        .all(Stmt::new(
            "SELECT retired_id FROM person_retired_ids WHERE person_id = $1",
            [person.into()],
        ))
        .await?
    {
        ids.push(row.col("retired_id")?);
    }
    Ok(ids)
}
