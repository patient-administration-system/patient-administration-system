# Decision records

Short records of the choices that shape the system, for someone arriving new. Each says what was decided, the reason **as the repository records it**, and what follows. They were written on 2026-12-10 from [`plan.md`](../../plan.md), [`tasks.md`](../../tasks.md) and the specification, not at the time of each decision; where no reason was written down, the record says so instead of supplying one.

The specification still decides behaviour. A record explains a choice; it does not make a rule.

| Record | Decision |
|---|---|
| [1](0001-rust-and-axum.md) | The API is Rust on Axum, with the `axa` crates |
| [2](0002-postgresql-and-sql-as-written.md) | PostgreSQL, with SQL written out and run through `sqlx` |
| [3](0003-sveltekit-backend-for-frontend.md) | The UI is a SvelteKit backend-for-frontend; the browser holds no token |
| [4](0004-paseto-per-user-tokens.md) | Per-user API tokens are PASETO v4.public, verified offline |
| [5](0005-identity-is-delegated.md) | The PAS holds ids, not people |
| [6](0006-audit-and-outbox-in-one-transaction.md) | A change, its audit row and its event commit together |
| [7](0007-a-score-may-only-add-support.md) | A score may only add support |

## Adding one

Copy the shape: **Status**, **Decision**, **Why**, **What follows**, **Not recorded**. Number it next in order, add it to the table, and link the task or requirement it comes from. A decision that changes behaviour is still a spec, code and test change ([`CONTRIBUTING.md`](../../CONTRIBUTING.md)).
