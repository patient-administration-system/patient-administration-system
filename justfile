# One entry point per CI job (QUAL-41, plan.md §16).
#
# .github/workflows/ci.yml calls these recipes, so a laptop, GitHub, and any second CI run the same commands.
# Installing a toolchain or caching stays in the workflow; every project command belongs here.
#
#   just             list the recipes
#   just ci          every check that needs no image build (needs DATABASE_URL, see `rust-db`)
#   just quick       the fast subset, under two minutes (QUAL-45)
#
# A recipe that needs PostgreSQL takes DATABASE_URL from the environment and refuses to start without it. The
# front-end reads DB_URL (axa 0.11); the database recipes pass DATABASE_URL to it unless DB_URL is set. On this
# project's development stack that is postgres://pas:pas_dev_password@127.0.0.1:5442/pas (see podman/compose.yml).

set shell := ["bash", "-euo", "pipefail", "-c"]

ui_dir := "patient-administration-system-ui-with-svelte"
# Rootless Podman is the container engine (spec/containerization-with-podman/index.md, NFR-52).
container_cmd := env_var_or_default("CONTAINER_CMD", "podman")

[private]
default:
    @just --list

# Everything that needs no image build. Stops at the first failure.
ci: rust rust-db deny ui docs

# Format, generated files, links, UI lint and type check. Under two minutes (QUAL-45).
quick: fmt docs-scripts ui-quick

# Cheap-first in-tree smoke checks (no Postgres); defers integration, DB, browser and container suites.
smoke *args:
    scripts/ci-local.sh --smoke {{ args }}

# Smoke checks for changed files only (`just changed` or `just changed origin/main`).
changed base="":
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -n "{{ base }}" ]; then
      exec scripts/ci-local.sh --changed "{{ base }}"
    else
      exec scripts/ci-local.sh --changed
    fi

# Install the smoke-first pre-push hook (PAS_PRE_PUSH_MODE=smoke|quick|full|off). Opt-in; `git push --no-verify` still skips it (QUAL-45).
hooks:
    git config core.hooksPath .githooks
    @echo "pre-push hook on. To turn it off: git config --unset core.hooksPath"

# The `rust` job: format, lint, and the tests that need no database.
rust: fmt clippy rca crypto test

fmt:
    cargo fmt --all -- --check

clippy:
    cargo clippy --workspace --all-targets --test needs_input -- -D warnings

# The cryptography inventory is complete, only the listed crates select ring, and nothing pins TLS groups (NFR-39).
crypto:
    python3 scripts/check-crypto-inventory.py

# The review greps of spec/rust-checked-arithmetic (RCA-ENF-5, RCA-ENF-7); the second is a ratchet.
rca:
    python3 scripts/check-checked-arithmetic.py

# The tests with no database, in parallel (cargo-nextest, `.config/nextest.toml`), then the doctests, which
# nextest does not run. The same tests as `cargo test --workspace`, none skipped.
test:
    cargo nextest run --workspace
    cargo test --workspace --doc

[private]
need-database:
    @test -n "${DATABASE_URL:-}" || { echo "DATABASE_URL is not set" >&2; exit 1; }

migrate: need-database
    cargo run -p patient-administration-system-migrations --bin pas-migrate -- up

# The `rust-db` job without coverage: the tests marked #[ignore], which fail (not skip) without a database.
# One test at a time (the `db` profile in `.config/nextest.toml`), each in its own process.
rust-db: migrate
    DB_URL="${DB_URL:-$DATABASE_URL}" cargo nextest run --workspace --profile db --run-ignored only

# `rust-db` on a freshly created empty database, `pas_fresh` beside the one DATABASE_URL names, as CI does. Use this to
# time or trust the suite: several tests scan whole tables, so on a long-lived dev database they slow with every
# run (cas5_noshow_test: 16 seconds fresh, 235 to 583 on a dev database with 355 000 appointments).
rust-db-fresh:
    podman exec "${PG_CONTAINER:-podman-postgres-1}" psql -U "${PGUSER:-pas}" -d postgres -c "DROP DATABASE IF EXISTS pas_fresh" -c "CREATE DATABASE pas_fresh"
    DATABASE_URL="${DATABASE_URL%/*}/pas_fresh" just rust-db

# The `rust-db` job as CI runs it: the database and unit tests in one run under coverage (cargo-llvm-cov, LLVM
# source-based coverage), written to lcov.info (QUAL-17). One thread, because the database tests share one database.
# The server's integration tests are one binary, so they share one process here: a test that changes an environment
# variable puts it back (`common::RestoreEnv`).
rust-db-coverage: migrate
    DB_URL="${DB_URL:-$DATABASE_URL}" cargo llvm-cov --workspace --lcov --output-path lcov.info --ignore-filename-regex 'patient-administration-system-with-rust/fuzz/' -- --include-ignored --test-threads=1

# The share of Rust lines, test code left out, that the tests must run (FND-69). Raise it when the figure has risen;
# never lower it to let a change through. The run says how many lines it is above the floor (FND-192); write the tests of new
# code before that is used up.
coverage_floor := "99.0"

# The line coverage of the last `rust-db-coverage`, per crate, from lcov.info.
coverage-summary:
    @python3 scripts/coverage-summary.py lcov.info

# The same, failing below the floor.
coverage-floor:
    @python3 scripts/coverage-summary.py lcov.info --floor {{ coverage_floor }}

# The lines no test ran in the last `rust-db-coverage`, per file, the file with the most of them first.
coverage-missing:
    @python3 scripts/coverage-summary.py lcov.info --missing

# Criterion benchmarks that need no database; reports in target/criterion (PERF-1).
bench:
    cargo bench -p patient-administration-system --bench hl7v2_bench --bench text_bench --bench fhir_bench --bench rules_bench --bench adt_bench --bench scheduling_bench --bench waitlist_bench --bench hub_bench

# The benchmarks against PostgreSQL: booking, slot and calendar queries, the router, outbox, HL7 dedupe, the work queue (PERF-1, PERF-3).
bench-db: migrate
    cargo bench -p patient-administration-system --bench db_bench

# Each mutant rebuilds the server crate, so expect a few minutes for each; survivors are in mutants.out/missed.txt.
# Example: `just mutants '**/support/mod.rs' cap10_support_test`.
# Mutation testing of one file against the unit tests and the named database tests, as the weekly job (QUAL-18).
mutants file *tests: migrate
    #!/usr/bin/env bash
    set -euo pipefail
    expr='kind(lib)'
    tests='{{tests}}'
    if [ -n "$tests" ]; then expr="$expr | (binary(main) & test(/^($(echo "$tests" | tr ' ' '|'))::/))"; fi
    cargo mutants -p patient-administration-system --file '{{file}}' --test-tool nextest \
      --cargo-test-arg=--profile=db --cargo-test-arg=--run-ignored=all --cargo-test-arg=-E "--cargo-test-arg=$expr"

# Profiles: smoke, load, stress, spike, soak (`just load soak 2h`); see operations/load-testing.md.
# A load test against a release server it starts and stops; report in target/load-report.json (PERF-1).
load profile="smoke" duration="": migrate
    scripts/load-test.sh --profile {{profile}} {{ if duration != "" { "--duration " + duration } else { "" } }}

# The `fhir-validation` job: real R4 responses against the official validator. Needs java and the network.
fhir: migrate
    java -version
    scripts/validate-fhir.sh

# The `deny` job: advisories, licences and sources, then unused dependencies.
deny:
    cargo deny --all-features check
    cargo machete

# The `ui` job.
[working-directory("patient-administration-system-ui-with-svelte")]
ui: ui-install
    pnpm audit --prod --audit-level high
    pnpm run types
    git diff --exit-code -- src/lib/server/api-types.ts
    pnpm run check
    pnpm run lint
    pnpm run test:coverage
    pnpm run build
    pnpm run bundle:check

[working-directory("patient-administration-system-ui-with-svelte")]
ui-install:
    pnpm install --frozen-lockfile

# The ui-e2e job caches the browser by this pinned package version. GitHub supplies GITHUB_OUTPUT;
# keeping the lookup here means the workflow itself still runs only named recipes.
[working-directory("patient-administration-system-ui-with-svelte")]
playwright-cache-key:
    @test -n "${GITHUB_OUTPUT:-}" || { echo "GITHUB_OUTPUT is not set" >&2; exit 1; }
    @version=$(node -p "require('@playwright/test/package.json').version"); echo "version=$version" >> "$GITHUB_OUTPUT"

[working-directory("patient-administration-system-ui-with-svelte")]
e2e-browser-install:
    pnpm exec playwright install --with-deps chromium

[private]
[working-directory("patient-administration-system-ui-with-svelte")]
ui-quick:
    pnpm run check
    pnpm run lint

# The binaries the browser suites run next to the UI.
e2e-build:
    cargo build --locked --bin pas-token-issuer --bin patient-administration-system --bin pas-migrate --bin pas-seed

# PostgreSQL, Keycloak and Valkey via rootless Podman. On a laptop, `podman ps` first and pass that stack's port variables (AGENTS.md).
e2e-up:
    scripts/podman-stack.sh up

# Wait for Keycloak's realm, for up to three minutes.
e2e-wait:
    scripts/podman-stack.sh wait

e2e-down:
    scripts/podman-stack.sh down

# The `ui-e2e` job's two suites: mocked API, then the real API (QUAL-20). Needs the browsers and `e2e-up`.
e2e: e2e-ui-build
    PAS_UI_PREBUILT=1 just e2e-suite
    PAS_UI_PREBUILT=1 just e2e-real-api

[private]
[working-directory("patient-administration-system-ui-with-svelte")]
e2e-ui-build:
    pnpm run build

[private]
[working-directory("patient-administration-system-ui-with-svelte")]
e2e-suite:
    pnpm exec playwright test --project=chromium --project=mobile

# How much of the web UI the mocked browser suite runs (FND-69): a build with source maps, the suite, and a table.
# Needs what `e2e` needs.
[working-directory("patient-administration-system-ui-with-svelte")]
e2e-coverage:
    rm -rf test-results/coverage
    PAS_UI_SOURCEMAP=1 pnpm run build
    PAS_UI_PREBUILT=1 E2E_COVERAGE=1 just e2e-suite
    @just e2e-coverage-summary

# The table of the last `e2e-coverage`; `just e2e-coverage-summary --missing` lists the files with lines not run.
[working-directory("patient-administration-system-ui-with-svelte")]
e2e-coverage-summary *args:
    @node scripts/e2e-coverage.mjs {{ args }}

[private]
[working-directory("patient-administration-system-ui-with-svelte")]
e2e-real-api:
    pnpm exec playwright test -c playwright.real-api.config.ts

# The two demo scripts the tutorials use, against a server it starts on DATABASE_URL (DOC-5). With KEYCLOAK_URL
# set, the identity check for the development realm's patient as well.
demos: migrate
    scripts/demo-test.sh

# The `docs` job. CI also runs lychee through its pinned action; this runs lychee when it is installed.
docs: docs-scripts script-tests
    #!/usr/bin/env bash
    set -euo pipefail
    if command -v lychee >/dev/null; then
      lychee --offline --config lychee.toml .
    else
      echo "lychee is not installed: the offline link check was NOT run (CI runs it)" >&2
    fi

# OPS-9: the example alert rules' own tests, with promtool from the digest-pinned Prometheus image (Podman).
alert-rules:
    podman run --rm -v "$PWD/operations/alerts:/r:ro" --entrypoint promtool \
      quay.io/prometheus/prometheus:v3.16.0@sha256:9332054523223e2ddc18d8101799d54a4a8d823b030c53216f063a6c117773cd test rules /r/pas.rules.test.yml

# The conformance evidence for a release, naming its commit (OEMR-10): target/conformance/evidence-<commit>.md.
conformance-release:
    python3 scripts/generate-conformance.py --release

[private]
docs-scripts:
    python3 scripts/check-links.py
    scripts/generate-status.sh --check
    python3 scripts/archive-tasks.py --check
    python3 scripts/generate-llms.py --check
    python3 scripts/generate-schema-map.py --check
    python3 scripts/check-hazard-log.py
    python3 scripts/check-nfr-tests.py
    python3 scripts/check-realm.py
    python3 scripts/check-dtac-review.py
    python3 scripts/generate-conformance.py --check
    python3 scripts/generate-faq-schema.py --check
    python3 scripts/check-ci-entry-points.py
    python3 scripts/check-containers.py
    python3 scripts/check-docs-facts.py

# Tests of the local gate and the hook; no database or build needed.
script-tests:
    scripts/ci-local-test.sh
    scripts/ci-changes-test.sh
    scripts/check-scheduled-runs-test.sh
    scripts/backup-test.sh
    scripts/restore-drill-test.sh
    scripts/podman-stack-test.sh
    python3 scripts/check-hazard-log.py --self-test
    scripts/check-hazard-log-test.sh
    python3 scripts/check-nfr-tests.py --self-test
    python3 scripts/check-ci-entry-points.py --self-test
    python3 scripts/check-containers.py --self-test
    python3 scripts/check-docs-facts.py --self-test
    python3 scripts/cargo-lock-to-cdx.py --self-test
    python3 scripts/container-release.py --self-test
    python3 scripts/update-container-digests.py --self-test
    scripts/scan-container.sh --self-test
    scripts/container-test.sh --self-test
    python3 scripts/container-drill-test.py
    python3 scripts/cache-images-test.py
    python3 scripts/check-mutation-run.py --self-test
    python3 scripts/criterion-summary.py --self-test
    python3 scripts/coverage-summary.py --self-test
    python3 scripts/archive-tasks.py --self-test
    python3 scripts/check-crypto-inventory.py --self-test
    python3 scripts/release-gate.py --self-test
    python3 scripts/check-realm.py --self-test
    python3 scripts/check-dtac-review.py --self-test
    python3 scripts/generate-faq-schema.py --self-test
    python3 scripts/generate-conformance.py --self-test

# The hazard log against a base commit: no hazard row deleted, closures only appended (SAFE-2);
# then the hazards whose code or tests the change since the base touches, for the CSO (SAFE-6).
hazards $base="HEAD^1":
    python3 scripts/check-hazard-log.py --base "$base"

# The last scheduled run of each workflow (fuzz, mutation, load, CodeQL): exit 1 if one failed. Asks GitHub.
scheduled:
    scripts/check-scheduled-runs.sh

# The whole local gate on one commit, in its own worktree, with its own database and build directory (QUAL-42).
gate *args:
    scripts/ci-local.sh {{ args }}

# Rewrite every generated file. Run before committing a change to docs or tests.
generate:
    scripts/generate-status.sh
    python3 scripts/generate-faq-schema.py
    python3 scripts/generate-llms.py
    python3 scripts/generate-schema-map.py

# The `workflows` job: SHA-256-verified actionlint (no Docker Hub) + zizmor offline audits.
workflows:
    scripts/run-actionlint.sh -color
    pipx run zizmor==1.31.1 --offline --min-severity low .github/workflows

# The `restore` job's drill: needs a migrated database in the container named by PG_CONTAINER.
restore: need-pg-container
    {{ container_cmd }} exec -i "$PG_CONTAINER" psql -U pas -d pas -v ON_ERROR_STOP=1 -q < scripts/restore-seed.sql
    scripts/restore-test.sh
    @# The tamper run must find a difference (exit 1); 0 means it noticed nothing, 2 that the drill itself failed.
    @# It must be one changed value, as a lost row is found by the count alone (FND-169).
    @status=0; said="$(RESTORE_DRILL_TAMPER=1 scripts/restore-test.sh 2>&1)" || status=$?; echo "$said"; \
      if [ "$status" -ne 1 ]; then echo "the tamper run should exit 1 (contents differ), not $status" >&2; exit 1; fi; \
      case "$said" in *"tampered with one value"*) ;; *) echo "the tamper run did not change one value" >&2; exit 1;; esac

# OPS-8: restore Keycloak's database into throwaway containers and sign in to it. Needs KC_ADMIN_USER and
# KC_ADMIN_PASSWORD_FILE (or KC_ADMIN_PASSWORD); reads from KC_SOURCE_CONTAINER (default podman-postgres-1).
keycloak-restore-drill:
    scripts/keycloak-restore-drill.sh

[private]
need-pg-container:
    @test -n "${PG_CONTAINER:-}" || { echo "PG_CONTAINER is not set" >&2; exit 1; }

# Start a throwaway PostgreSQL for `restore` and DB CI jobs (digest-pinned, non-Docker).
restore-up name="pg" port="5432":
    #!/usr/bin/env bash
    set -euo pipefail
    pg_image="public.ecr.aws/docker/library/postgres:19@sha256:a3b48114862b375a73475637947e96ac529f8833eb805f85e9b3c7257e5f03e8"
    if [[ -n "${PAS_OCI_CACHE:-}" ]]; then
      pg_image="$(python3 scripts/cache-images.py "$PAS_OCI_CACHE" postgres-19)"
    fi
    podman run -d ${PAS_OCI_CACHE:+--pull=never} --tmpfs /var/lib/postgresql --name "{{ name }}" \
      --security-opt no-new-privileges \
      --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER --cap-add SETGID --cap-add SETUID \
      --pids-limit 256 --memory 1g --cpus 2 \
      -e POSTGRES_USER=pas -e POSTGRES_PASSWORD=pas_dev_password \
      -e POSTGRES_DB=pas -p "127.0.0.1:{{ port }}:5432" \
      "$pg_image"
    for _ in $(seq 1 60); do
      if podman exec "{{ name }}" pg_isready -q -h 127.0.0.1 -U pas; then exit 0; fi
      sleep 1
    done
    echo "PostgreSQL did not become ready" >&2
    exit 1

# The `container` job for one image: `just container server` or `just container ui`.
# Builds an OCI image from scratch, scans OS + app packages (including static Cargo crates), and runs runtime tests.
container image:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{ image }}" in
      server)
        file=patient-administration-system-with-rust/Containerfile
        context=.
        min_app=400
        ;;
      ui)
        file={{ ui_dir }}/Containerfile
        context={{ ui_dir }}
        min_app=5
        ;;
      *) echo "unknown image: {{ image }} (server or ui)" >&2; exit 1 ;;
    esac
    base_args=(--format oci)
    if [[ -n "${PAS_OCI_CACHE:-}" ]]; then
      base="$(python3 scripts/cache-images.py "$PAS_OCI_CACHE" debian-trixie-slim)"
      base_args+=(--pull=never --build-arg "BASE_IMAGE=$base")
    fi
    podman build "${base_args[@]}" -f "$file" -t "pas-{{ image }}" "$context"
    scripts/scan-container.sh "pas-{{ image }}" --min-os-pkgs 1 --min-app-pkgs "$min_app"
    CONTAINER_CMD=podman scripts/container-test.sh "pas-{{ image }}"

# Run all 4 steps of spec/containerization-with-podman/index.md "Test independence".
container-independence:
    scripts/test-container-independence.sh

container-drill-sign:
    scripts/test-container-independence.sh sign

container-drill-restore:
    scripts/test-container-independence.sh restore

# Verify and rescan the signed archives of the latest release.
container-rescan:
    scripts/rescan-release.sh
    python3 scripts/update-container-digests.py --check || test "$?" -eq 1

# The `fresh-clone` job's checks and builds, from the tree as it stands.
fresh-clone: lockfile-checks
    cargo fetch --locked
    # Cargo's offline mode alone cannot stop a build script from fetching Swagger UI (FND-140).
    SWAGGER_UI_DOWNLOAD_URL=file:///missing-swagger-ui.zip cargo build --workspace --frozen
    cd {{ ui_dir }} && pnpm install --frozen-lockfile && pnpm run build

# The toolchain pin and the one lockfile rule (QUAL-3). RUST_TOOLCHAIN is checked only when it is set, as in CI.
[private]
lockfile-checks:
    #!/usr/bin/env bash
    set -euo pipefail
    pinned="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)"
    if [[ -n "${RUST_TOOLCHAIN:-}" && "$pinned" != "$RUST_TOOLCHAIN" ]]; then
      echo "rust-toolchain.toml ($pinned) != CI ($RUST_TOOLCHAIN)" >&2
      exit 1
    fi
    extra="$(git ls-files '*/Cargo.lock')"
    test -z "$extra" || { echo "crate-level lockfiles: $extra" >&2; exit 1; }
    grep -q -- '--locked' patient-administration-system-with-rust/Containerfile
