//! Part of [`super`]: budget.

use super::*;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt, Transact};

impl AnalyticsService {
    /// Per-caller query budget for a day (`PAS_ANALYTICS_QUERY_BUDGET`, default 100).
    ///
    /// Suppression protects one answer. Someone who may ask many differently shaped questions can still
    /// subtract one answer from another to recover a hidden cell (a window that differs by a week, a split that
    /// adds a dimension). The PAS cannot make that impossible for a free-form feed, so it makes it **bounded and
    /// visible**: every query is recorded in the audit log with its shape, and a caller who has used the
    /// day's budget is refused until tomorrow. The rest of the defence is people: who is given the
    /// feed, and the data-sharing terms they sign (`governance/analytics-differencing.md`).
    pub fn query_budget() -> Result<i64> {
        Ok(env::int("PAS_ANALYTICS_QUERY_BUDGET")?)
    }

    /// Record one query against the caller's daily budget, or refuse it. Anonymous callers share one budget.
    pub async fn charge_query(
        &self,
        report: &str,
        shape: serde_json::Value,
        ctx: &UserContext,
    ) -> Result<()> {
        let budget = Self::query_budget()?;
        let who = ctx
            .user_id
            .clone()
            .unwrap_or_else(|| "anonymous".to_string());
        let lock_key = format!("analytics_budget:{who}");
        let entity_id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, report.as_bytes());
        let ctx = ctx.clone();
        // Serialize per-caller budget checks so concurrent requests cannot race past the daily cap (FR-151).
        self.db
            .in_txn::<_, ()>(|txn| {
                Box::pin(async move {
                    txn.run(Stmt::new(
                        "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                        [lock_key.into()],
                    ))
                    .await?;
                    let used = txn
                        .one(Stmt::new(
                            "SELECT count(*)::bigint AS n FROM audit_log WHERE action = 'analytics_query' \
                             AND COALESCE(user_id, 'anonymous') = $1 AND at > now() - interval '24 hours'",
                            [who.into()],
                        ))
                        .await?
                        .ok_or_else(|| Error::internal("a count returned no row"))?
                        .col::<i64>("n")?;
                    if used >= budget {
                        return Err(Error::forbidden(
                            "the day's analytics query budget has been used; it renews 24 hours after each query",
                        ));
                    }
                    AuditLogRepository::log(
                        txn,
                        "analytics",
                        entity_id,
                        "analytics_query",
                        None,
                        Some(shape),
                        &ctx,
                    )
                    .await
                })
            })
            .await
    }

    /// The smallest cell the feed will ever show: `PAS_ANALYTICS_K`, default 10, never below 5.
    pub fn minimum_k() -> Result<i64> {
        Ok(env::int("PAS_ANALYTICS_K")?)
    }
}
