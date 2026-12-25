//! The PAS schema: the files in `migrations/sql`, applied in order by sqlx and embedded in the binary.
//!
//! A migration is `<version>_<name>.up.sql` with its `.down.sql`, or a single `<version>_<name>.sql` when it is
//! forward-only (the first six: undoing them would lose identity data).
//!
//! # History
//!
//! These began as SeaORM migrations. Each database's record of them was carried into `_sqlx_migrations` (SQLX-1),
//! and the carrying over is gone with SeaORM: migration 61 drops the old record, `seaql_migrations`.
#![cfg_attr(not(test), forbid(unsafe_code))]
// Production code handles every failure; tests may unwrap (QUAL-12).
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::indexing_slicing,
        clippy::string_slice,
        clippy::panic_in_result_fn,
        clippy::unwrap_in_result,
        // RCA-ENF-3: an arithmetic operation that can overflow is checked, or carries a written proof (RCA-EXC-2).
        clippy::arithmetic_side_effects,
        // RCA-CONV-1, RCA-CONV-2: a numeric conversion is lossless (`From`), checked (`TryFrom`), or carries a written proof.
        clippy::as_conversions,
        clippy::cast_lossless,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        // RCA-DIV-3: a division that drops its remainder says so. RCA-ENF-1: a number's type is written, not guessed.
        clippy::integer_division,
        clippy::modulo_arithmetic,
        clippy::default_numeric_fallback,
        // RCA-FLT-1, RCA-FLT-2: floats are for statistics, each with its reason; money is never one.
        clippy::float_arithmetic,
        clippy::float_cmp,
        clippy::lossy_float_literal,
        // RCA-EXC-6: an exception is expected, with its reason, so it is reported when it is no longer needed.
        clippy::allow_attributes
    )
)]

use sqlx::PgPool;
use sqlx::migrate::{MigrateError, Migrator};

pub use axa_postgres_sqlx::MigrationStatus;

/// Every migration, embedded at compile time.
pub static MIGRATOR: Migrator = sqlx::migrate!("./sql");

/// Apply every migration still pending.
///
/// # Errors
///
/// Fails when a migration fails, or an applied one no longer matches its file.
pub async fn up(pool: &PgPool) -> Result<(), MigrateError> {
    axa_postgres_sqlx::migrate(pool, &MIGRATOR).await
}

/// Apply migrations up to and including `version`, and no further. For tests of the schema at a past point.
///
/// # Errors
///
/// As [`up`].
pub async fn up_to(pool: &PgPool, version: i64) -> Result<(), MigrateError> {
    let mut partial = Migrator {
        migrations: MIGRATOR.migrations.clone(),
        ignore_missing: true,
        ..Migrator::DEFAULT
    };
    partial.migrations.to_mut().retain(|m| m.version <= version);
    partial.run(pool).await
}

/// Revert the newest `steps` migrations. A forward-only migration has no down file, so it stays applied.
///
/// # Errors
///
/// Fails on a database error or a failed down migration.
pub async fn down(pool: &PgPool, steps: u32) -> Result<(), MigrateError> {
    axa_postgres_sqlx::revert(pool, &MIGRATOR, steps).await
}

/// Everything of ours in the schema: tables, functions and types, but not what an extension made. One statement, so it
/// empties the schema or changes nothing.
const EMPTY: &str = r"
DO $$
DECLARE
    item record;
BEGIN
    FOR item IN
        SELECT format('DROP TABLE IF EXISTS public.%I CASCADE', c.relname) AS remove, 1 AS turn
        FROM pg_class c
        WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p')
          AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = c.oid AND d.deptype = 'e')
        UNION ALL
        SELECT format('DROP ROUTINE IF EXISTS %s CASCADE', p.oid::regprocedure), 2
        FROM pg_proc p
        WHERE p.pronamespace = 'public'::regnamespace
          AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = p.oid AND d.deptype = 'e')
        UNION ALL
        SELECT format('DROP TYPE IF EXISTS public.%I CASCADE', t.typname), 3
        FROM pg_type t
        WHERE t.typnamespace = 'public'::regnamespace AND t.typtype IN ('d', 'e')
          AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = t.oid AND d.deptype = 'e')
        ORDER BY turn, remove
    LOOP
        EXECUTE item.remove;
    END LOOP;
END
$$";

/// Empty the schema and apply every migration. **This destroys all data.** `axa_postgres_sqlx::dangerously_recreate`
/// leaves functions behind, and the migrations that make one then fail (FND-69).
///
/// # Errors
///
/// As [`up`].
pub async fn fresh(pool: &PgPool) -> Result<(), MigrateError> {
    sqlx::raw_sql(EMPTY).execute(pool).await?;
    up(pool).await
}

/// The rules that rows stored before them do not keep, as `table: rule` (FND-106). New and changed rows keep them. Once
/// the old rows are put right, `ALTER TABLE … VALIDATE CONSTRAINT …` settles it.
///
/// # Errors
///
/// Fails on a database error.
pub async fn unkept_rules(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT conrelid::regclass || ': ' || conname FROM pg_constraint WHERE NOT convalidated ORDER BY 1",
    )
    .fetch_all(pool)
    .await
}

/// Every migration, oldest first, with whether it has run.
///
/// # Errors
///
/// Fails on a database error.
pub async fn status(pool: &PgPool) -> Result<Vec<MigrationStatus>, MigrateError> {
    Ok(axa_postgres_sqlx::status(pool, &MIGRATOR).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::postgres::PgPoolOptions;

    #[test]
    fn the_migrations_are_all_there_and_the_first_six_are_forward_only() {
        let ups: Vec<_> = MIGRATOR
            .iter()
            .filter(|m| !m.migration_type.is_down_migration())
            .collect();
        assert_eq!(ups.len(), 106);
        let downs = MIGRATOR
            .iter()
            .filter(|m| m.migration_type.is_down_migration())
            .count();
        assert_eq!(downs, 100);
        assert!(ups[..6].iter().all(|m| !m.migration_type.is_reversible()));
        assert!(ups[6..].iter().all(|m| m.migration_type.is_reversible()));
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL and DATABASE_URL"]
    async fn up_up_to_and_status_agree_on_the_complete_schema() {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .expect("connect to PostgreSQL");

        up(&pool).await.expect("apply pending migrations");
        up_to(&pool, 20_261_225_000_106)
            .await
            .expect("apply through the newest migration");
        let statuses = status(&pool).await.expect("read migration status");

        assert_eq!(statuses.len(), 106);
        assert!(statuses.iter().all(|migration| migration.applied));
        assert_eq!(statuses.last().unwrap().version, 20_261_225_000_106);
    }
}
