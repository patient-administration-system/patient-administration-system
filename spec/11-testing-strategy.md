# 11. Testing strategy

| Layer | Tool | Needs | Run |
|---|---|---|---|
| Rust unit | `cargo test` | nothing | every push |
| Rust integration | `cargo test -- --ignored` | PostgreSQL (`DATABASE_URL`) | every push, in the `rust-db` job |
| UI unit | Vitest | nothing | every push |
| UI browser | Playwright + axe | Keycloak (`podman/compose.yml`), mock PAS API | every push |
| Keycloak recovery (OPS-8, NFR-52) | `just keycloak-restore-drill` | Disposable browser stack | every push, in the `ui-e2e` job |
| Dependencies | `cargo deny check` | nothing | every push |
| Hazard history (SAFE-2, SAFE-6) | `just hazards <base>` and `scripts/check-hazard-log-test.sh` | Git history back to the base | every push and pull request, in the docs job |
| Links | `scripts/check-links.py` / lychee | nothing | every push |

Rules: database tests are `#[ignore]`d and fail loudly without a database (NFR-10); the server crate's integration tests are one binary, `tests/main.rs`, with each file a module, so a test that changes process-wide state (an environment variable, the global log subscriber, the job registry) puts it back or has its own `[[test]]` (QUAL-59); a requirement names its test or says "not yet tested" (§6, §7); a bug fix adds the test that would have caught it.

For FR-284 and FR-285 run `cargo test -p patient-administration-system --test main identity_interop_test -- --ignored --test-threads=1` with a migrated PAS test database. Set `PERSON_SERVICE_LIVE_URL` and `WORKER_SERVICE_LIVE_URL` to freshly started, disposable test services only. These tests create, change and delete synthetic records, including the fixed identifier in the Patient example. Each URL left unset selects that service's in-memory test client.

The Keycloak drill MUST restore the browser fixture into an isolated PostgreSQL instance, start Keycloak without realm import or administrator bootstrap, sign in and match the source snapshot’s realm user count. The dump MUST have mode 0600. The drill MUST remove its temporary containers and volumes on success or failure.

Known gaps are listed in §6 and §7 as "not yet tested".

## Chaos testing

Seeded tests that hit every route with hostile input, run the reminder ladder against a failing carrier, race callers for one slot, and make the API misbehave under the UI. See [`governance/chaos-testing.md`](../governance/chaos-testing.md). FR-153 to FR-156.

## Where the checks run

A check is not finished until one command runs it on a developer's machine and the same command runs it in CI. CI is a second runner of the same recipes, not the only place they can run (QUAL-41, `plan.md` §16).

- **Local gate (QUAL-42).** Classic mode (`scripts/ci-local.sh [commit]`, `just gate`) uses a clean worktree, its own build directory, a fresh database per run, and refuses when the database clock and the host clock differ by more than 30 seconds (seen 2026-11-04). Fast in-tree modes (`--smoke`, `--changed [base]`, `--quick`, `just smoke`, `just changed`) reuse `CARGO_TARGET_DIR`, need no PostgreSQL, stop on the first failing gate by default (`--keep-going` overrides), and defer integration binaries (`tests/main.rs`), doctests, `rust-db`, `fhir-validation`, `deny`, `restore`, UI build/bundle/audit/e2e, and container builds to `just ci`, classic `scripts/ci-local.sh`, or GitHub CI. `scripts/ci-changes.sh` maps changed files to affected projects (`--local-projects` and `--needs-script-tests`, verified by `scripts/ci-changes-test.sh`). See [Test and local CI optimizations](tests/optimizations/index.md) (`TO-*`) for the full normative specification, cache rules, and measured timings.
- **Smoke-first pre-push hook (QUAL-45, QUAL-60).** Opt-in (`just hooks`). `.githooks/pre-push` classifies pushed commit diffs via `scripts/ci-changes.sh --local-projects`, defaults to `PAS_PRE_PUSH_MODE=smoke` (`smoke|quick|full|off`), and deduplicates across `origin`'s four push mirrors using a SHA-256 stamp in `target/ci-local/pre-push.stamp` (re-running only missing delta projects, never stamping failures, and invalidating on tracked/untracked/mode changes). Pure non-DOM UI unit tests opt into `// @vitest-environment node`, keeping SvelteKit/DOM tests on `jsdom`.
- **Fresh clone (FND-140).** After `cargo fetch --locked`, the workspace MUST build with `cargo build --workspace --frozen` without a separate Swagger UI download. `just fresh-clone` points the download at a missing archive. The server test `swagger_serves_the_embedded_page_and_assets` checks the page, bundle, stylesheet and OpenAPI URL.
- **Independent check.** The local machine is arm64 macOS; CI is x86_64 Linux. A local pass does not show that the image builds or that an x86_64-only fault is absent. Until a second CI exists (QUAL-44), GitHub's `ci-ok` stays the required, independent check. The local result is a record, and becomes an authority only by a decision (QUAL-43).
- **Weekly runs.** Fuzzing, mutation testing and the load test run on a schedule, where no push is waiting for them, and from 21 November to 6 December 2026 two of them failed every week unseen. `just scheduled` (`scripts/check-scheduled-runs.sh`) lists the last scheduled run of each workflow and fails when one failed; the local gate ends with it as a warning, not counted in its result. It reaches whoever runs the gate; nothing pages anyone.
- **Public repository.** Fork pull requests are never run on a self-hosted runner.

## The database test runner (TST-4)

**Decision, 2026-12-13: the gate keeps nextest**, one process per test (`just rust-db`). Libtest, every test in one process (`cargo test -- --ignored --test-threads=1`), is faster, and it suits a quick local run. Nextest stays the gate because 46 test sites set environment variables, and in one process a test that forgets to restore one changes every later test. Nextest also gives each test its own timeout and a JUnit report. Revisit if the database tests start to take long enough to matter, which is also the condition for splitting them in two (TST-5).

The measurement behind it: the server's `main` test binary, its 675 database tests, on fresh copies of one migrated database (Postgres in the Podman VM, Apple silicon), alternating order. The machine was not quiet: another build was running, and the load average is given for each run. Both runners ran the same 675 test names, and every run passed all of them.

| Run | Runner | Seconds | Load average at start |
|---|---|---|---|
| 1 | libtest | 96 | 21.9 |
| 2 | nextest | 157 | 20.3 |
| 3 | nextest | 118 | 18.2 |
| 4 | libtest | 88 | 10.4 |
| 5 | nextest | 127 | 10.1 |
| 6 | libtest | 89 | 12.5 |

During run 1, at most 3 connections to the test database were open at any moment, sampled every 5 seconds. So the guess from an earlier attempt, that one process lets earlier tests' pools pile up, does not hold. That attempt's `PoolTimedOut` failures came with a VM clock 28 minutes behind and another project loading the machine.

## Coverage and what a test must show (audit of 2026-12-22)

**The goal is 99% of lines in every Rust crate and in the UI.** On 2026-12-22 Rust was at 97.6% (domain 99.4, load generator 98.1, HL7 v2 codec 97.8, operator front-end 97.8, server 97.4, migrations 91.7), counting test code inside source files. The UI's `src/lib/server/` was at 97.3% and CI requires 95%.

For each crate and for the workspace, `just coverage-summary` MUST show the counts and the extra hits needed to reach 99% at the current denominator (FND-141). At most one line in every complete hundred may be missed. A rounded percentage cannot decide this. Keep Vitest and Playwright results separate. The browser report includes the pages, shared code and server code that the production build maps to source lines. Vitest MUST measure the whole UI at the 99% line floor. It includes the pages, route handlers, hooks, shared code and server library in `src/`, excluding generated API types and declarations. The server library retains its own 95% floors for statements, branches, functions and lines. The page tests use the browser suite's typed PAS fixture on an ephemeral loopback port and render the result of each page's own loader.

**Local Rust measurements on 2026-12-25 (FND-141).** With the database tests included, the workspace covered 47,373 of 47,814 lines (99.078%). All six crates met the goal. The server reached 99.019%, load generator 99.024%, operator front-end 99.069%, domain 99.561%, migrations 100% and HL7 v2 codec 100%.

**Measured by CI on 2026-12-23: Rust 99.02%** (46,820 of 47,282 lines), test code left out (HL7 v2 codec 100, domain 99.4, operator front-end 99.0, server 98.99, migrations 98.9, load generator 98.8). CI fails below `coverage_floor` in the justfile, now 99.0, which may only rise (FND-69). That leaves room for ten lines: a change with new code brings its tests. `just coverage-missing` lists the lines no test runs. Most are the answer to something that cannot happen in a sound database (a stored value that does not read back, a count that gives no row) or to a race lost at one exact moment; they stay in the count. Two kinds of line are left out of it: test code, and the inside of a log call, which LLVM counts as not run even when it ran, because the `log` feature writes the arguments out twice.

**Local UI measurements on 2026-12-25 (FND-141).** Vitest ran 2,260 of 2,272 lines (99.47%). The server library reached 99.38% of lines. The 195 Playwright tests with a stand-in API ran 3,356 of 3,835 mapped lines (87.5%). `just e2e-coverage` measures it and CI prints it; no floor yet. The browser suite uses in-memory sessions. Vitest also exercises Redis setup, malformed replies and reconnects. The tests against the real API are not measured.

On a Rust from Homebrew, which has no `llvm-profdata`, set `LLVM_COV` and `LLVM_PROFDATA` to those of a Homebrew LLVM of the same major version.

Coverage says a line ran, not that it is right: tests already ran 822 of the 837 Rust lines that the audit's findings cite. So:

- A test of something that reads an event or a message MUST take it from the code that writes it, not from a copy in the test.
- A test of a limit, a date rule or a capacity MUST try the edge and one step either side.
- A test that a job is safe to repeat MUST run it twice at the same moment without the lease.
- A rule that covers every route (an audit row, a refusal) MUST be tested over the list of routes taken from the router, so that a new route cannot be missed.

These apply to new and changed tests from this date; older tests are brought into line as each finding is fixed.
