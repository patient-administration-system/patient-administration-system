# Test and Local CI Optimization Specification (TO)

**Status:** active specification covering `QUAL-41`, `QUAL-42`, `QUAL-45`, `QUAL-51`, `QUAL-52`, `QUAL-59`, `QUAL-60`, and `TST-4` (2026-12-19). This document specifies the normative rules, invariants, execution tiers, crate and profile boundaries, runner selections, change-classification contracts, pre-push deduplication, and verification harnesses that keep local testing fast and CPU-frugal without weakening safety, clinical, security, or release guarantees.

The key words `MUST`, `MUST NOT`, `REQUIRED`, `SHALL`, `SHALL NOT`, `SHOULD`, `SHOULD NOT`, `RECOMMENDED`, `MAY`, and `OPTIONAL` in this document are to be interpreted as described in RFC 2119 and RFC 8174.

Related specifications: [Specification index](../../index.md), [Testing strategy](../../11-testing-strategy.md), [Architecture](../../08-architecture.md), [Implementation status](../../14-implementation-status.md), [Rust checked arithmetic](../../rust-checked-arithmetic/index.md), and [Benchmarks and load tests](../../../operations/load-testing.md).

---

## 1. Problem & Non-Weakening Safety Invariants

Interactive development, hook checks, and multi-agent verification previously saturated local CPU and wall clock because: (1) compiler wrapper overrides (`kache`) modified `CC`/`CXX`, causing `cc-rs` to rebuild native dependencies and downstream crates on alternate invocations; (2) 156 integration test files linked separate debug binaries and debug dependencies carried full DWARF info; (3) long-lived development databases accumulated hundreds of thousands of rows, turning whole-table test scans (`cas5_noshow_test`) into 4–10 minute bottlenecks; (4) pure TypeScript UI unit suites booted 26 separate `jsdom` environments unnecessarily; and (5) `git push` across `origin`'s four mirror push URLs re-executed gates back-to-back.

Optimizations in this repository are governed by four strict non-weakening invariants:

- **TO-SAFE-1 (No assertion or threshold weakening).** An optimization MUST NOT delete tests, relax assertions, skip failing tests to force green, lower Vitest's 95% statements/branches/functions/lines coverage floors, weaken `[workspace.lints]` or crate-root `deny` rules, relax [`scripts/check-checked-arithmetic.py`](../../../scripts/check-checked-arithmetic.py) (`RCA-*` ratchet), or silence a census test.
- **TO-SAFE-2 (Arithmetic overflow checking stays enabled).** Every `[profile.release]` and test configuration MUST keep `overflow-checks = true` (`RCA-ENF-4`). Profile adjustments for dependency debuginfo (`debug = false` under `[profile.dev.package."*"]`) MUST NOT disable runtime overflow checks or assertions in workspace crates.
- **TO-SAFE-3 (No silent skips).** Any check omitted by `--smoke`, `--changed`, or `--quick` MUST be named in the terminal summary as deferred, and any gate narrowed by `PAS_CI_ONLY` MUST be recorded as `off`. A gate that cannot run due to missing local prerequisites MUST emit `SKIP` with its reason and exit non-zero (`exit 2`) unless `PAS_CI_ALLOW_SKIP=1` is explicitly set.
- **TO-SAFE-4 (Deferred checks remain enforced upstream).** Every gate deferred from `--smoke`, `--changed`, or `--quick` (integration binaries `tests/main.rs`, `hub5_no_personal_data_leaks_test`, `hub6_health_test`, doctests, `rust-db`, `fhir-validation`, `deny`, `restore`, UI audit/types/`test:coverage`/build/`bundle:check`/Playwright e2e, `workflows`, `container`, and `fresh-clone`) MUST remain enforced by `just ci`, classic [`scripts/ci-local.sh`](../../../scripts/ci-local.sh) (`just gate`), and [`.github/workflows/ci.yml`](../../../.github/workflows/ci.yml) (`ci-ok`).

---

## 2. Dual-Mode Execution Tiers & Gate Ordering

Local and hosted verification operate across explicit tiers so routine edits finish in seconds while clean-room verification remains complete:

| Tier | Entry point | Scope | Default stop behaviour | When run |
|---|---|---|---|---|
| 0 (`pre-push`) | [`.githooks/pre-push`](../../../.githooks/pre-push) (`just hooks`) | `--smoke` (`PAS_PRE_PUSH_MODE=smoke\|quick\|full\|off`) for pushed changed projects + `docs`, deduplicated across the mirrors | Fail-fast in `--smoke`/`--quick` | Every `git push` |
| 1a (`--changed`) | [`scripts/ci-local.sh`](../../../scripts/ci-local.sh) `--changed [base]` (`just changed`) | Working tree (else `HEAD~1..HEAD`, else `<base>..HEAD` + worktree); selects projects via [`scripts/ci-changes.sh`](../../../scripts/ci-changes.sh); defaults to `--smoke` | Fail-fast (`--keep-going` overrides) | After each focused edit |
| 1b (`--quick`) | `scripts/ci-local.sh --quick` (`just quick`) | `rust-fmt`, `docs-scripts`, `ui-check`, `ui-lint` in-tree | Fail-fast (`--keep-going` overrides) | Rapid format/type/docs check |
| 1c (`--smoke`) | `scripts/ci-local.sh --smoke` (`just smoke`) | Cheap-first 3-stage in-tree pipeline reusing incremental `CARGO_TARGET_DIR`, no Postgres required | Fail-fast (`--keep-going` overrides) | Quick cross-repo confidence |
| 1d (Classic gate) | `scripts/ci-local.sh [commit]` (`just gate`) | Isolated detached `git worktree`, `CARGO_TARGET_DIR=target/ci-local/build`, `CARGO_INCREMENTAL=0`, scratch Postgres `pas_ci_<sha12>_<pid>`, `check_clock` (`CI_LOCAL_MAX_SKEW=30`), `rust rust-db deny ui docs`, JSON record, `check-scheduled-runs.sh` warning | Keep-going (`--fail-fast` overrides) | Pre-merge clean-room verification |
| 2 (Hosted CI) | [`.github/workflows/ci.yml`](../../../.github/workflows/ci.yml) | Unconditional clean `ubuntu-24.04` 11-job suite (`rust`, `rust-db`, `fhir-validation`, `deny`, `ui`, `ui-e2e`, `docs`, `workflows`, `restore`, `container` matrix, `fresh-clone`) + `ci-ok` | Independent per job (`ci-ok` enforces `FAILED=false`, `CANCELLED=false`, `SKIPPED=false`) | Every push to `main`, PR, and `workflow_dispatch` |

- **TO-TIER-1 (Cheap-first 3-stage ordering in `--smoke`).** [`scripts/ci-local.sh`](../../../scripts/ci-local.sh) `--smoke` MUST execute in three stages:
  1. Zero-build checks (`rust-fmt`, `rust-rca` via `check-checked-arithmetic.py`, `rust-crypto` via [`scripts/check-crypto-inventory.py`](../../../scripts/check-crypto-inventory.py), `ui-lint`, `docs-scripts` via `just docs-scripts`, plus `docs-script-tests` via `just script-tests` when `--needs-script-tests` is `true` or `PAS_SMOKE_SCRIPT_TESTS=1`);
  2. Single-pass static compilation and type checks (`rust-clippy` running `cargo clippy --workspace --lib --bins -- -D warnings`, `ui-check`);
  3. Fast unit/smoke suites (`rust-test-smoke` running `--workspace --lib` via `cargo-nextest` or `cargo test`, `ui-unit` running `pnpm test`, plus `mobile-swift-test` and `mobile-kotlin-test` when their platforms and Lily checkouts are available).
- **TO-TIER-2 (Fail-fast vs keep-going defaults).** `--smoke` and `--quick` MUST stop after the first failing gate unless `--keep-going` is supplied, whereas classic isolated-worktree mode MUST run all selected jobs unless `--fail-fast` is supplied.
- **TO-TIER-3 (No-op exit on empty change set).** `scripts/ci-local.sh --changed` MUST exit `0` without compiling or running tests when no files changed in scope (clean working tree with no `HEAD~1`, empty diff, or `--local-projects` producing an empty set).
- **TO-TIER-4 (`--changed` diff base selection & `--list`).** Without `[base]`, `--changed` MUST inspect uncommitted working-tree modifications (`git diff --name-only HEAD`, `--cached`, and untracked non-ignored files) when non-empty, else `HEAD~1..HEAD`. With `[base]`, it MUST inspect `<base>..HEAD` plus working-tree changes; `--changed upstream` resolves `@{upstream}` with fallback to `git merge-base HEAD origin/main`. Passing `--list` MUST print selected gate or job names and exit `0` without side effects.
- **TO-TIER-5 (Unconditional GitHub CI & `just` entry-point parity).** [`.github/workflows/ci.yml`](../../../.github/workflows/ci.yml) MUST keep every job unconditional because `ci-ok` enforces `SKIPPED == false` so branch protection never passes on a skipped required job. Every non-setup project step in `ci.yml` MUST invoke a recipe in [`justfile`](../../../justfile), enforced by [`scripts/check-ci-entry-points.py`](../../../scripts/check-ci-entry-points.py) (`QUAL-41`), ensuring local and hosted runs execute identical commands.

---

## 3. Path Classification & Cross-Project Census Integrity

All automated selection of CI areas (`rust`, `ui`, `swift`, `kotlin`) and local project slices (`rust`, `ui`, `swift`, `kotlin`, `docs`, plus `--needs-script-tests`) MUST have one source of truth in [`scripts/ci-changes.sh`](../../../scripts/ci-changes.sh).

- **TO-CHG-1 (Conservative catch-all).** Any changed path not matched by an earlier rule in `scripts/ci-changes.sh` (including `justfile` and workflow files) MUST enable every CI area and every local project (`rust ui swift kotlin docs`) and set `--needs-script-tests` to `true`, so new build or workflow files cannot bypass checks.
- **TO-CHG-2 (Documentation & generator precedence).** Known docs-only inputs (`patient-administration-system-*/CHANGELOG.md`, `scripts/generate-*`, `scripts/check-*`, `scripts/ci-*`, `scripts/*-test.sh`, `spec/*`, `governance/*`, `operations/*`, `*.md`, `llms.txt`, `llms.json`, `CITATION.cff`, `CODEOWNERS`, `lychee.toml`) MUST appear above project catch-alls and set `docs` only unless a test or build reads them (for example `governance/personal-data-inventory.csv`, `governance/cryptography-inventory.md`, `spec/openapi.json`, `governance/translation-review.md`, `podman/keycloak/pas-realm.json`).
- **TO-CHG-3 (Local vs CI cross-project asymmetry).** Edits to `Cargo.toml`, `patient-administration-system-ui-with-svelte/package.json` (read by Rust's licence census), `patient-administration-system-ui-with-svelte/src/lib/messages/*` (read by Swift and Kotlin catalogue tests), and `patient-administration-system-mobile-app-with-swift/Sources/PASMobileCore/Resources/*` (read by Kotlin's `CatalogueTest`) MUST enable their downstream consumer flags in CI mode while `--local-projects` scopes to the edited local project so routine local edits do not trigger cross-ecosystem rebuilds.
- **TO-CHG-4 (20-entry external-read census enforcement).** [`scripts/ci-changes-test.sh`](../../../scripts/ci-changes-test.sh) MUST scan `.rs`, `.ts`, `.js`, `.mjs`, `.swift`, `.kt`, and `.kts` files across Rust, front-end, UI, Swift, and Kotlin directories for cross-directory reads (`../...`, `join`/`appending`, plus explicit multi-argument reads totaling 20 tracked external paths) and MUST fail if any referenced file fails to trigger its reading project in CI mode.
- **TO-CHG-5 (`script-tests` gating in `--smoke`).** `docs-script-tests` (`just script-tests`) MUST run in `--smoke` only when `--needs-script-tests` returns `true` (`scripts/*`, `.githooks/*`, `justfile`, unknown paths) or `PAS_SMOKE_SCRIPT_TESTS=1`.

---

## 4. Rust, Cargo, Crates, Profiles & `kache` Cache Rules

- **TO-RUST-1 (Six workspace crates & fuzz isolation).** The root [`Cargo.toml`](../../../Cargo.toml) coordinates six workspace members: [`patient-administration-system-with-rust`](../../../patient-administration-system-with-rust/Cargo.toml) (Axum API server), [`domain/`](../../../patient-administration-system-with-rust/domain/Cargo.toml) (`patient-administration-system-domain`), [`hl7v2/`](../../../patient-administration-system-with-rust/hl7v2/Cargo.toml) (`patient-administration-system-hl7v2`), [`migrations/`](../../../patient-administration-system-with-rust/migrations/Cargo.toml) (`pas-migrate`), [`load/`](../../../patient-administration-system-with-rust/load/Cargo.toml) (`pas-load`), and [`patient-administration-system-frontend`](../../../patient-administration-system-frontend/Cargo.toml) (Axum + `axa` operator pages). Pure rules in `domain/` and `hl7v2/` MUST carry zero web, HTTP client, database driver, or async runtime dependencies (enforced by [`qual52_domain_boundary_test.rs`](../../../patient-administration-system-with-rust/tests/qual52_domain_boundary_test.rs)). `patient-administration-system-with-rust/fuzz/` stays excluded from the workspace so sanitizer fuzz builds link `hl7v2/` without the server (~0.9 GB peak RSS vs ~32 GB; `QUAL-51`, `QUAL-52`).
- **TO-RUST-2 (`[workspace.lints]`, crate-root denials, and `just rca`).** `[workspace.lints.clippy]` in root `Cargo.toml` denies `dbg_macro`, `allow_attributes_without_reason`, and `too_many_lines` (`too-many-lines-threshold = 150` in [`clippy.toml`](../../../clippy.toml)) while allowing `manual_saturating_arithmetic`, `unnecessary_fold`, and `unwrap_or_default` (which are governed instead by `just rca` / `scripts/check-checked-arithmetic.py` and `clippy.toml` `disallowed-methods`/`disallowed-types`). Crate roots ([`src/lib.rs`](../../../patient-administration-system-with-rust/src/lib.rs), [`src/main.rs`](../../../patient-administration-system-with-rust/src/main.rs), [`domain/src/lib.rs`](../../../patient-administration-system-with-rust/domain/src/lib.rs), [`hl7v2/src/lib.rs`](../../../patient-administration-system-with-rust/hl7v2/src/lib.rs), [`patient-administration-system-frontend/src/lib.rs`](../../../patient-administration-system-frontend/src/lib.rs), [`patient-administration-system-frontend/src/main.rs`](../../../patient-administration-system-frontend/src/main.rs)) declare `#![cfg_attr(not(test), forbid(unsafe_code))]` and `#![cfg_attr(not(test), deny(...))]` for `unwrap_used`, `expect_used`, `panic`, `unreachable`, `todo`, `unimplemented`, `indexing_slicing`, `string_slice`, `panic_in_result_fn`, `unwrap_in_result`, `arithmetic_side_effects`, and `as_conversions`. Clippy commands MUST pass `-- -D warnings` with no extra CLI `-D clippy::...` flags so Cargo preserves fingerprint reuse across invocations.
- **TO-RUST-3 (`kache` stripping without invalidating `cc-rs`).** Unless `PAS_CI_KEEP_CACHE=1`, `scripts/ci-local.sh` MUST strip `kache/shims` from `PATH`, unset `RUSTC_WRAPPER`, `CARGO_BUILD_RUSTC_WRAPPER`, `CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER`, and `CC_KNOWN_WRAPPER_CUSTOM`, and unset `CC`, `CXX`, `HOST_CC`, and `HOST_CXX` **only** when their existing values contain `kache`. Scripts MUST NOT export a default `CC` or `CXX`, preventing `cc-rs` (`rerun-if-env-changed=CC`) from rebuilding native dependencies (`aws-lc-sys`, `ring`) across shell and runner runs.
- **TO-RUST-4 (Debuginfo & Cargo profiles).** `[profile.dev]` sets `debug = "line-tables-only"` and `split-debuginfo = "unpacked"`, and `[profile.dev.package."*"]` sets `debug = false` to eliminate dependency DWARF overhead in link steps. `[profile.release]` keeps `overflow-checks = true`, `lto = true`, `codegen-units = 1`, and `strip = true`; `[profile.mutants]` inherits `test` with `debug = "none"` and `incremental = false`.
- **TO-RUST-5 (Folded `tests/main.rs` binary).** [`patient-administration-system-with-rust/Cargo.toml`](../../../patient-administration-system-with-rust/Cargo.toml) sets `autotests = false` and folds 154 integration test files as modules into [`tests/main.rs`](../../../patient-administration-system-with-rust/tests/main.rs) (`QUAL-59`), leaving only `hub5_no_personal_data_leaks_test` (global log subscriber) and `hub6_health_test` (registered background jobs) as separate `[[test]]` binaries.
- **TO-RUST-6 (Smoke library tests vs full suites).** `rust-test-smoke` in `--smoke` MUST run `--workspace --lib` (preferring `cargo-nextest`, falling back to `cargo test`), deferring `tests/main.rs`, `hub5`, `hub6`, and doctests (`cargo test --workspace --doc`) to `just test`, `just ci`, and classic `scripts/ci-local.sh`.

---

## 5. Database Runner & Fresh-Database Rules (`TST-4`)

- **TO-DB-1 (Process-isolated `nextest --profile db` vs `libtest`).** [`.config/nextest.toml`](../../../.config/nextest.toml) defines `[profile.db]` (`database` group `max-threads = 1`, `slow-timeout` 120 s / `terminate-after = 10`). Per `TST-4`, `just rust-db` and CI MUST keep `cargo nextest run --workspace --profile db --run-ignored only` (one process per test) because 46 test sites mutate process environment variables; `cargo test --workspace -- --ignored --test-threads=1` (`libtest`) runs faster in one process (at most 3 open database connections) and MAY be used for quick local verification. `just rust-db-coverage` runs `cargo llvm-cov --workspace --lcov --output-path lcov.info -- --include-ignored --test-threads=1` in one process, relying on `common::RestoreEnv` in env-mutating tests (`nfr41`, `nfr42`).
- **TO-DB-2 (Fresh scratch databases for volume & timing integrity).** Long-lived development databases accumulate rows across runs, causing whole-table scan suites (`cas5_noshow_test`) to degrade from ~16 s to 235–583 s on a 355,000-appointment database. `just rust-db-fresh` drops and recreates `pas_fresh` beside `DATABASE_URL` before running `just rust-db`, and classic `scripts/ci-local.sh` creates a per-run `pas_ci_<sha12>_<pid>` database and drops it on `EXIT`.
- **TO-DB-3 (Database clock skew guard).** Classic `scripts/ci-local.sh` MUST run `check_clock` (`CI_LOCAL_MAX_SKEW=30`, overridable via `CI_LOCAL_DB_CLOCK_CMD`) before creating the worktree and again immediately before `rust-db`, exiting `3` on drift past the limit so Podman VM clock skew never causes spurious time-window failures.

---

## 6. Front-End (Vitest, SvelteKit & Playwright) Rules

- **TO-UI-1 (`node` opt-in for pure UI unit tests).** Pure TypeScript unit test files under `patient-administration-system-ui-with-svelte/tests/unit/` MUST declare `// @vitest-environment node` at line 1. [`guard.test.ts`](../../../patient-administration-system-ui-with-svelte/tests/unit/guard.test.ts) and [`route-helpers.test.ts`](../../../patient-administration-system-ui-with-svelte/tests/unit/route-helpers.test.ts) MUST remain on [`vite.config.ts`](../../../patient-administration-system-ui-with-svelte/vite.config.ts)'s default `jsdom` environment because SvelteKit's test build resolves the browser variant whose `redirect()` reads `window`. The sign-in route tests use that redirect too. The page tests render Svelte components in `jsdom`.
- **TO-UI-2 (Coverage, install, build, and Playwright decoupled from `--smoke`).** `ui-unit` in `--smoke` runs `pnpm test` (`vitest run` without `--coverage`) directly when `node_modules/.bin` exists, skipping redundant `pnpm install --frozen-lockfile`. `just ui` and CI enforce `pnpm audit --prod --audit-level high`, `pnpm run types` + `git diff --exit-code -- src/lib/server/api-types.ts`, `pnpm run check`, `pnpm run lint`, `pnpm run test:coverage` (99% lines across the UI and 95% statements/branches/functions/lines on `src/lib/server/**`), `pnpm run build`, and `pnpm run bundle:check`. Browser suites (`e2e-suite` and `e2e-real-api`, sharing one `e2e-ui-build` and `pas-token-issuer`) remain in `just e2e` / `ui-e2e`.

---

## 7. Pre-Push Hook & Mirror SHA-256 Deduplication

- **TO-HOOK-1 (Smoke-first pre-push hook & git env clearing).** [`.githooks/pre-push`](../../../.githooks/pre-push) (`just hooks`) classifies pushed commit ranges (`base..local_sha`) with `scripts/ci-changes.sh --local-projects`, appends `docs` whenever non-empty commits are pushed, exits `0` on branch deletions or zero-diff pushes, falls back to all projects on an unknown remote commit, and defaults to `PAS_PRE_PUSH_MODE=smoke` (`smoke|quick|full|off`). `scripts/ci-local.sh` clears `$(git rev-parse --local-env-vars)` on entry so hook variables never affect temporary git worktrees.
- **TO-HOOK-2 (mirror SHA-256 stamp deduplication).** `pre-push` computes a SHA-256 state fingerprint over `(mode, run_script_tests, PAS_CI_ALLOW_SKIP, PAS_CI_KEEP_CACHE, HEAD, git status --porcelain, git diff --binary HEAD, sorted untracked non-ignored file hashes, and any untracked local private-identifiers override file if present)` and records verified project names in `target/ci-local/pre-push.stamp` (overridable via `PAS_PRE_PUSH_STAMP`):
  - Consecutive pushes across `origin`'s mirrors (GitHub, GitLab and Codefloe) whose required projects are already stamped skip cleanly;
  - If an older mirror lags behind and needs extra projects under the same state, `pre-push` executes **only** the missing delta (`PAS_CI_ONLY="$missing"`) and writes the union;
  - Any failing gate leaves no stamp (and removes any stale mismatching stamp); any working-tree, untracked-file, `HEAD`, or mode change invalidates the stamp (`PAS_PRE_PUSH_NO_CACHE=1` bypasses).
- **TO-HOOK-3 (Uncommitted-change warning).** Because local gates evaluate the working tree while `git push` sends commits, `pre-push` MUST warn when any checked project directory contains uncommitted tracked changes.

---

## 8. Measured Evidence

### 8.1 Database Runner (`TST-4`), Fresh DB & UI Vitest (`QUAL-60`) Measurements

| Target / Benchmark | Before / Baseline | After / Comparison | Effect |
|---|---|---|---|
| `main` binary DB suite (675 tests, alternating fresh copies, Podman Postgres 19, Apple silicon, load 10.1–21.9) | `nextest --profile db`: `157 s`, `118 s`, `127 s` | `libtest --test-threads=1`: `96 s`, `88 s`, `89 s` (max 3 open DB connections) | `nextest` kept in CI for env-var isolation (46 sites); `libtest` documented for quick local runs |
| `cas5_noshow_test` (table-scan volume sensitivity) | `235–583 s` on dev DB (355,000 appointments) | `16 s` via `just rust-db-fresh` (`pas_fresh`) | ~14.7×–36.4× wall-time reduction |
| UI `pnpm run test:coverage` (26 of 28 files in `node`, `guard.test.ts` + `route-helpers.test.ts` in `jsdom`) | `3.21 s` real / `10.52 s` user CPU | `1.44 s` real / `5.31 s` user CPU (467 passed, 2 skipped; `96.71%` stmts, `95.75%` branches, `96.25%` funcs, `97.33%` lines) | ~2.2× real / ~2.0× user CPU; >= 95% floor held |

### 8.2 Observed Local CI Slice & Mode Timings (`perf/local-ci-smoke`, `QUAL-60`)

| Command | Scope | Wall time | Notes |
|---|---|---|---|
| `PAS_CI_ONLY=docs sh scripts/ci-local.sh --smoke` | `docs` smoke slice | `1.40 s` | `docs-scripts` |
| `PAS_CI_ONLY=rust sh scripts/ci-local.sh --smoke` | `rust` smoke slice | `6.47 s` | `rust-fmt`, `rust-rca`, `rust-crypto`, `rust-clippy`, `rust-test-smoke` (984 lib tests) |
| `PAS_CI_ONLY=ui sh scripts/ci-local.sh --smoke` | `ui` smoke slice | `7.71 s` | `ui-lint`, `ui-check`, `ui-unit` |
| `sh scripts/ci-local.sh --changed` | Changed-project smoke run | `37.71 s` | Includes `docs-script-tests` when triggered |
| `sh scripts/ci-local.sh --smoke` | Full `--smoke` run (all projects) | `56.01 s` | Includes `mobile-swift-test` and `mobile-kotlin-test` |

---

## 9. Verification Harness & Regression Censuses

- **TO-VER-1 (Classifier & 20-entry external-read census).** [`scripts/ci-changes-test.sh`](../../../scripts/ci-changes-test.sh) (in `just script-tests`) verifies CI/local classification, `--needs-script-tests`, exit `64` on unknown flags, and the 20-entry external-file-read census across Rust, UI, Swift, and Kotlin sources/tests.
- **TO-VER-2 (Local runner, clock skew & mirror hook suite).** [`scripts/ci-local-test.sh`](../../../scripts/ci-local-test.sh) (in `just script-tests`) tests `CI_LOCAL_DB_CLOCK_CMD` skew limits (`±74 min` and `-31 s` -> exit `3`, `-5 s` -> exit `0`, unreadable -> exit `1`), `PAS_CI_ONLY`, `PAS_SMOKE_SCRIPT_TESTS`, `--changed` working tree vs `HEAD~1..HEAD` vs `<base>..HEAD`, `PAS_PRE_PUSH_DRY_RUN`, 3-mirror single run, lagging-mirror delta run, failure non-stamping, dirty/untracked/mode invalidation, `PAS_PRE_PUSH_NO_CACHE=1`, and `PAS_PRE_PUSH_MODE=off`.
- **TO-VER-3 (CI entry-point & documentation parity).** [`scripts/check-ci-entry-points.py`](../../../scripts/check-ci-entry-points.py) (`--self-test` in `just script-tests`, workflow check in `just docs-scripts`) enforces `just` recipe parity in `.github/workflows/ci.yml`, alongside [`scripts/generate-status.sh`](../../../scripts/generate-status.sh) `--check` and link validation in `just docs-scripts`.

---

## 10. Deferred Work & Open Tradeoffs

- **TO-OPEN-1 (Live `git push` run to every mirror).** Multi-mirror stamp deduplication was verified in a throwaway repository by `scripts/ci-local-test.sh`; live execution across all three remote push URLs remains to be observed on push.
- **TO-OPEN-2 (`jsdom` retention for SvelteKit redirect tests).** `guard.test.ts` and `route-helpers.test.ts` intentionally remain on `jsdom` because SvelteKit's test build resolves the browser `redirect()` helper reading `window`.
- **TO-OPEN-3 (Conditional GitHub CI vs `ci-ok`).** Hosting all 11 CI jobs unconditionally prevents `SKIPPED == false` failures in `ci-ok`; narrowing CI jobs via `scripts/ci-changes.sh` would require an explicit `ci-ok` policy change.
- **TO-OPEN-4 (Parallel DB sharding `TST-5`).** Sharding `rust-db` across multiple scratch databases remains deferred while `just rust-db` finishes in roughly two minutes.
