//! Follow-up target dates and the delayed-follow-up report (NEW-15).
//!
//! A follow-up waiting-list entry can carry the date by which the patient should be seen. Health boards in
//! Wales report every month how many follow-up patients are past that date, booked and not booked, banded by
//! how far past (Digital Health and Care Wales change notice DSCN 2020/18). This module records the target
//! (a named person, audited) and builds that count.
//!
//! - **How far past** is the days past the target as a share of the interval the target set: an entry
//!   added on day 0 with a target of day 28, seen on day 56, is 100% delayed.
//! - **The bands** are on time, under 50%, 50% to 99%, and 100% or more. They follow the change notice as
//!   far as it was read for NEW-15; check them against the current notice before relying on the report.
//! - **No identifiers**, and small cells are withheld as in the analytics feed (CAP-11): a cell under `k` is
//!   hidden, and a single hidden cell hides the smallest other one so it cannot be worked out from the total.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use jiff::{Timestamp, civil::Date};
use patient_administration_system_domain::arith::checked_sum;
use uuid::Uuid;

use crate::analytics::{shown_total, suppress};
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::validation::named_person;
use crate::{Error, Result};

pub use patient_administration_system_domain::follow_up_delay::*;

pub struct FollowUpDelayService {
    db: Pool,
}

impl FollowUpDelayService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }

    /// Record the date by which a waiting or booked entry's follow-up is due, with the person who set it.
    pub async fn set_target(
        &self,
        entry_id: Uuid,
        target: Date,
        set_by: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        self.set_target_if_unchanged(entry_id, target, set_by, None, ctx)
            .await
    }

    /// [`Self::set_target`] that refuses with `PreconditionFailed` when the entry has changed since the caller
    /// read it (OFH-11). `expected` `None` skips the comparison; the row is locked either way.
    pub async fn set_target_if_unchanged(
        &self,
        entry_id: Uuid,
        target: Date,
        set_by: &str,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<()> {
        let set_by = named_person(set_by, "set_by: the person setting the target is required")?;
        let txn = self.db.begin_txn().await?;
        let before = txn
            .one(Stmt::new("SELECT follow_up_target, updated_at FROM waitlist_entries WHERE id = $1 AND status IN ('waiting','booked') FOR UPDATE",
                [entry_id.into()],
            ))
.await?
            .ok_or_else(|| Error::not_found(format!("waiting or booked waiting-list entry {entry_id}")))?;
        let old: Option<Date> = before.col("follow_up_target")?;
        let stored: jiff::Timestamp = before.col("updated_at")?;
        if !crate::api::rest::concurrency::is_current(stored, expected) {
            return Err(Error::precondition_failed(
                "the waiting-list entry has changed since it was read; read it again",
            ));
        }
        txn.run(Stmt::new("UPDATE waitlist_entries SET follow_up_target = $2, follow_up_target_set_by = $3, updated_at = now() \
             WHERE id = $1",
            [entry_id.into(), target.into(), set_by.into()],
        ))
.await?;
        AuditLogRepository::log(
            &txn,
            "waitlist_entry",
            entry_id,
            "set_follow_up_target",
            Some(serde_json::json!({ "follow_up_target": old })),
            Some(serde_json::json!({ "follow_up_target": target, "set_by": set_by })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)
    }

    /// The delayed-follow-up count as of `today` (the clinic's date), with cells under `k` withheld.
    pub async fn report(&self, today: Date, k: i64) -> Result<DelayReport> {
        let rows = self
            .db
            .all(Stmt::text(
                "SELECT status, created_at, follow_up_target FROM waitlist_entries \
                 WHERE follow_up_target IS NOT NULL AND status IN ('waiting','booked')",
            ))
            .await?;
        let tz = crate::inbound::messages::timezone()?;
        let mut counts = std::collections::BTreeMap::<(bool, &str), i64>::new();
        for booked in [false, true] {
            for b in BANDS {
                counts.insert((booked, b), 0);
            }
        }
        for r in &rows {
            let status: String = r.col("status")?;
            let added: Timestamp = r.col("created_at")?;
            let target: Date = r.col("follow_up_target")?;
            let pct = delay_percent(added.to_zoned_datetime(tz.clone()).date(), target, today);
            let count = counts.entry((status == "booked", band(pct))).or_insert(0);
            *count = crate::arith::add("delay count", *count, 1)?;
        }
        let total = checked_sum(counts.values().copied())
            .ok_or_else(|| Error::internal("a report total is too large to hold"))?;
        let cells = suppress(
            counts
                .into_iter()
                .map(|((booked, b), n)| {
                    (
                        vec![
                            ("booked".to_string(), booked.to_string()),
                            ("band".to_string(), b.to_string()),
                        ],
                        n,
                    )
                })
                .collect(),
            k,
        );
        Ok(DelayReport {
            as_of: today,
            k,
            total: shown_total(total, k),
            cells,
        })
    }
}
