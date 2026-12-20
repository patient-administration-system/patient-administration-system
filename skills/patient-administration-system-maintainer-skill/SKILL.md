---
name: patient-administration-system-maintainer-skill
description: Expert maintainer workflow for the Patient Administration System repository (Rust Axum API with sqlx, pure domain and HL7 v2 crates, SvelteKit 3 UI in 52 locales, Axum/axa dashboard, Swift and Kotlin patient apps in 21 languages, specs, governance, just recipes, releases). Use when changing code, specs, migrations, tasks.md, CI, governance or translations, reviewing a change, preparing a release, or picking the next backlog item. For running or using the product see patient-administration-system-skill.
---

# Maintaining the Patient Administration System

Read `AGENTS.md` (a map plus tested rules; keep it under 40 KB: `wc -c AGENTS.md`) and `CLAUDE.md`, then the `spec/`
files and the `AGENTS.md` of any project you touch (`patient-administration-system-with-rust/AGENTS.md` and its `AGENTS/`,
`patient-administration-system-frontend/AGENTS.md`). The spec is the single source of truth; where a file disagrees, fix
the file or change the spec on purpose in the same commit. The user skill is `patient-administration-system-skill`.

## Map

| Where | What |
|---|---|
| `patient-administration-system-with-rust/` | API (Axum, sqlx through `src/db/sql.rs` `Stmt`/`run`/`one`/`all`), `domain/` crate (no web, no database), `hl7v2/` crate (HL7 v2 codec, no web, no database), `load/` crate (`pas-load`), `migrations/` crate (own crate, binary `pas-migrate`) |
| `patient-administration-system-ui-with-svelte/` | SvelteKit 3, Svelte 5, Lily, Keycloak sign-in, catalogue in `src/lib/messages/*.json` |
| `patient-administration-system-frontend/` | Axum/axa server-rendered ops dashboard |
| `...-mobile-app-with-swift/`, `...-with-kotlin/` | patient apps, demo data until NFR-35 holds (`spec/mobile-apps/index.md`) |
| `spec/` | numbered chapters (FR in `06`, NFR in `07`, `14` generated status, `16` open questions, `18` change control) |
| `tasks.md`, `plan.md` | live queue (update with every change) and research |
| `governance/`, `operations/`, `podman/`, `scripts/` | clinical safety, DPIA, inventory; runbook; dev stack; generators |
| `justfile`, `.githooks/` | one recipe per CI job; `just hooks` installs the opt-in pre-push hook |

## Rules

1. **Three-part rule**: spec edit + code edit + test edit (`agents/spec-driven-development.md`). A new requirement adds an
   `FR-n` row in `spec/06-functional-requirements.md` naming its test; then update `tasks.md`,
   `governance/personal-data-inventory.csv` for new tables or columns, and `operations/runbook.md` if an operator must act.
2. **Tested rules**: `tests/cap10_support_test.rs` rejects columns named like `score`, `rank`, `penal`, `suppress`,
   `overbook`, `withhold`, `do_not_contact`, `risk`... (only `noshow_assessments.probability` is allowed, with a reason).
   Gated features stay inert until a switch AND named people. Analytics k never below 5.
3. **Rust**: edition 2024; no `unwrap()`/`expect()` in production code; every `#[allow]` has `reason = "..."`; money is
   `Decimal`, times `jiff::Timestamp` (dates `jiff::civil::Date`); multi-row changes share one transaction with the audit row and outbox row; never hold a
   lock guard across `.await`; never byte-slice untrusted `&str`; no SQL, paths or stack traces in client-visible errors. Integration tests are folded into `tests/main.rs` (`autotests = false`), except `hub5` and `hub6`.
4. **UI**: every string is a catalogue key; all 52 locales must have exactly the English keys and placeholders
   (`tests/unit/i18n.test.ts`); new routes go in `tests/e2e/a11y.spec.ts`; no inline `<style>` or scripts (CSP); shared
   constants out of `+page.server.ts` into `src/lib`.
5. **Clock-dependent tests** must not depend on when they run (set `PAS_QUIET_HOURS=off`, centre windows at noon).
6. **Outward actions need an explicit go-ahead**: no crates.io or registry publish, tag, version bump, repository
   settings change or external send (REL-1 is intentionally not done). A workflow_dispatch dry run of the release workflow
   builds and publishes nothing. Close a pull request only when asked.
7. Podman, not Docker. `podman compose up` recreates containers: pass the same `PAS_*_PORT` variables, check `podman ps`.

## Gates

```sh
cargo fmt --all -- --check                       # from the ROOT: migrations crate too
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                           # DB tests are #[ignore]d; `just test` runs them with nextest
podman compose -f podman/compose.yml up -d postgres   # PAS_PG_PORT=5442 if busy
cargo test --workspace -- --ignored --test-threads=1  # or `just rust-db`; `just rust-db-fresh` builds a fresh DB (~4 min)
cd patient-administration-system-ui-with-svelte && pnpm run check && pnpm run lint && pnpm test
MOCK_PORT=4191 KEYCLOAK_URL=http://localhost:8190 npx playwright test
# docs: CI fails on stale generated files
scripts/generate-status.sh && scripts/generate-status.sh --check
python3 scripts/check-links.py && python3 scripts/generate-llms.py && python3 scripts/generate-schema-map.py --check
```

`just` lists the recipes: `just smoke` (cheap-first in-tree checks, no Postgres), `just changed` (smoke checks for changed files only), `just quick` (under two minutes), `just ci` (everything that needs no image build, needs `DATABASE_URL`), `just deny`, `just mutants`, `just bench`, `just load`, `just gate` (isolated local gate via `scripts/ci-local.sh`).
`Makefile` provides `make ci-minimum-supported-rust-version`, `make test-benchmarks`, and `make test-coverage`.
MSRV is 1.98 (`cargo +1.98 check --workspace --all-targets`). After pushing, check `gh run list` and fix a red run first.

## CI and releasing

Workflows in `.github/workflows/`: `ci.yml` (calls the just recipes), `codeql.yml`, `fuzz.yml`, `mutation.yml`,
`performance.yml`, `release.yml`. CI asserts `rust-toolchain.toml`'s channel equals `RUST_TOOLCHAIN` in `ci.yml`.
Release: tag `vX.Y.Z` must agree with the server crate version and a `CHANGELOG.md` entry (the workflow's verify job
checks it); it builds both images, makes SBOMs and publishes. Only on an explicit go-ahead.

## Managing the work

`tasks.md` lists open items (mostly people and contracts: Clinical Safety Officer under DCB0129, DPIA sign-off, carriers,
penetration test, usability testing, translation review); questions for the owner are in `spec/16-open-questions.md`.
Governance and clinical safety live in `governance/` and `spec/hazard/`. Security reports: `SECURITY.md`. Before saying
"done": say which gates you ran and which you did not, and what the change cannot show.
