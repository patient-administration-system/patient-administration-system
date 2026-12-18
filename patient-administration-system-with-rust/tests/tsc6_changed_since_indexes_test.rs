//! TSC-6 and FR-252: the "what changed since" lists and the daily audit export can read their window from an
//! index in the order they return it, rather than reading the whole table and sorting it. Needs PostgreSQL:
//! `cargo test -- --ignored`.

use crate::common;

use sqlx::PgPool;

/// The plan the database would use for `query` if reading the index in order were the only choice worth having. A
/// test table is small, so left alone the planner prefers a sequential scan, or a bitmap scan and a sort, whatever
/// indexes exist, and which one it picks changes with the table's statistics.
async fn plan(pool: &PgPool, query: &str) -> String {
    let mut tx = pool.begin().await.unwrap();
    for off in [
        "SET LOCAL enable_seqscan = off",
        "SET LOCAL enable_bitmapscan = off",
    ] {
        sqlx::query(off).execute(&mut *tx).await.unwrap();
    }
    let rows: Vec<(String,)> = // The queries are this file's own literals.
    sqlx::query_as(sqlx::AssertSqlSafe(format!("EXPLAIN {query}")))
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows.into_iter()
        .map(|(l,)| l)
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn each_change_poll_and_the_audit_export_reads_its_window_from_an_index_in_order() {
    let pool = PgPool::connect(&common::database_url().unwrap())
        .await
        .unwrap();
    let window = "'2001-01-01T00:00:00Z'::timestamptz";
    let end = "'2001-01-02T00:00:00Z'::timestamptz";
    for (index, query) in [
        (
            "idx_appointments_updated",
            format!(
                "SELECT * FROM appointments WHERE updated_at >= {window} AND updated_at < {end} ORDER BY updated_at, id LIMIT 101"
            ),
        ),
        (
            "idx_coverages_updated",
            format!(
                "SELECT * FROM coverages WHERE updated_at >= {window} AND updated_at < {end} ORDER BY updated_at, id LIMIT 101"
            ),
        ),
        (
            "idx_referrals_updated",
            format!(
                "SELECT * FROM referrals r WHERE r.updated_at >= {window} AND r.updated_at < {end} ORDER BY r.updated_at, r.id LIMIT 101"
            ),
        ),
        (
            "idx_waitlist_entries_updated",
            format!(
                "SELECT * FROM waitlist_entries WHERE updated_at >= {window} AND updated_at < {end} ORDER BY updated_at, id LIMIT 101"
            ),
        ),
        (
            "idx_encounters_updated",
            format!(
                "SELECT * FROM encounters WHERE deleted_at IS NULL AND updated_at >= {window} AND updated_at < {end} ORDER BY updated_at, id LIMIT 101"
            ),
        ),
        (
            "idx_rtt_pathways_updated",
            format!(
                "SELECT * FROM rtt_pathways WHERE updated_at >= {window} AND updated_at < {end} ORDER BY updated_at, id LIMIT 101"
            ),
        ),
        (
            "idx_audit_log_at",
            format!(
                "SELECT * FROM audit_log WHERE at >= {window} AND at < {end} ORDER BY at, id LIMIT 1000"
            ),
        ),
    ] {
        let p = plan(&pool, &query).await;
        assert!(p.contains(index), "{index} is not used:\n{p}");
        assert!(
            !p.contains("Sort"),
            "{index}: the rows are sorted after reading, not read in order:\n{p}"
        );
    }
}
