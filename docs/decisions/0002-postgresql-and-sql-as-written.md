# 2. PostgreSQL, with SQL written out and run through `sqlx`

**Status.** In force since 2026-11-06 (SQLX-1).

**Decision.** PostgreSQL 19 is the only database. The schema is plain SQL migration files, applied by `pas-migrate`. Every query is literal SQL run through one small layer (`src/db/sql.rs`: `Stmt`, `run`, `one`, `all`). There is no ORM.

**Why.**

- The move from SeaORM was asked for by the maintainer and planned in stages ([`plan.md`](../../plan.md) §17). By then the code already held 486 raw-SQL calls beside 29 entities, so the ORM was one of two ways of doing the same thing.
- The rules that matter are database rules: row locks for bed allocation and booking, CHECK constraints for every state column, audit and outbox rows in the same transaction. SQL as written shows them.
- Migrations must build the schema from nothing, so the database tests run on the development database and on a freshly created one ([`AGENTS.md`](../../AGENTS.md)).

**What follows.** Queries are checked when they run, not when they compile (SQLX-1 says so plainly), so a query without a test is unchecked: `tests/qual7_sql_prepares_test.rs` prepares them, and the state lists in code are compared with their CHECK constraints (`tests/qual28_state_lists_test.rs`). Every column is classified in the personal-data inventory, and a test fails when one is missing (NFR-12).

**Not recorded.** A comparison with other databases. PostgreSQL was the starting point.
