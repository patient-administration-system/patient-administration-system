#!/bin/sh
# Which CI areas or local projects a set of changed files affects (QUAL-42, QUAL-45). Reads paths on stdin.
#
# Default (no flag): prints key=value outputs:
#   rust=true|false
#   ui=true|false
#   swift=true|false
#   kotlin=true|false
#
# With --local-projects: prints space-separated local ci-local.sh project names (`rust ui swift kotlin docs`)
# for the changed files, deferring cross-project census checks (e.g. UI -> Rust/Swift/Kotlin) to full CI.
# With --needs-script-tests: prints `true` or `false` (whether scripts/, .githooks/, or justfile changed).
set -eu

mode="ci"
case "${1:-}" in
  "") ;;
  --local-projects) mode="local" ;;
  --needs-script-tests) mode="script-tests" ;;
  *)
    echo "usage: sh scripts/ci-changes.sh [--local-projects | --needs-script-tests]" >&2
    exit 64
    ;;
esac

rust=false
ui=false
swift=false
kotlin=false

l_rust=false
l_ui=false
l_swift=false
l_kotlin=false
l_docs=false
l_script_tests=false

while IFS= read -r path; do
  [ -n "$path" ] || continue
  case "$path" in
    # Per-project changelogs are checked by docs only.
    patient-administration-system-*/CHANGELOG.md)
      l_docs=true ;;
    # Scripts that exercise the Rust server/FHIR/load suite.
    scripts/validate-fhir.sh | scripts/load-test.sh | scripts/demo-test.sh | scripts/container-test.sh | \
    scripts/check-containers.py | scripts/scan-container.sh | scripts/container-release.py | \
    scripts/test-container-independence.sh | scripts/cargo-lock-to-cdx.py | scripts/podman-stack.sh | \
    scripts/ensure-trivy.sh | scripts/run-actionlint.sh | scripts/update-container-digests.py)
      rust=true
      l_rust=true
      l_docs=true
      l_script_tests=true ;;
    # Repo maintenance, docs, and local-CI/hook scripts + their tests.
    scripts/generate-*.sh | scripts/generate-*.py | scripts/check-*.py | scripts/check-*.sh | \
    scripts/ci-*.sh | scripts/*-test.sh | scripts/backup*.sh | scripts/restore*.sh | \
    scripts/release-gate.py | scripts/release-notes.sh | scripts/coverage-summary.py | \
    scripts/criterion-summary.py | scripts/chaos-podman.sh | scripts/dev-auth.sh | \
    scripts/keycloak-restore-drill.sh | scripts/rca-input-baseline.txt | .githooks/*)
      l_docs=true
      l_script_tests=true ;;
    # Workspace Cargo manifest is read by the UI e2e token issuer helper too.
    Cargo.toml)
      rust=true
      ui=true
      l_rust=true ;;
    # Rust toolchain and workspace config.
    rust-toolchain.toml | Cargo.lock | clippy.toml | .config/nextest.toml | deny.toml | .cargo/*)
      rust=true
      l_rust=true ;;
    # External files read by Rust crates/tests or checked by Rust/docs gates.
    governance/personal-data-inventory.csv | governance/retention-schedule.md | \
    governance/national-assumptions-baseline.csv | governance/regulatory-regime-map.md | \
    governance/cryptography-inventory.md | \
    governance/crypto-inventory.csv | governance/container-dependencies.md | \
    governance/container-vulnerability-exceptions.json | \
    podman/dependencies.json | podman/postgres/* | podman/base/* | podman/zot/* | trivy.yaml | \
    spec/locales.md | spec/figures.md | spec/containerization-with-podman/* | \
    operations/* | \
    LICENSE.md | LICENSES/* | SECURITY.md)
      rust=true
      l_rust=true
      l_docs=true ;;
    # OpenAPI schema is checked by Rust tests and consumed by UI typegen.
    spec/openapi.json)
      rust=true
      ui=true
      l_rust=true
      l_ui=true
      l_docs=true ;;
    # External files read by UI tests/config.
    governance/translation-review.md | podman/keycloak/pas-realm.json | podman/compose.yml)
      ui=true
      l_ui=true
      l_docs=true ;;
    # UI package.json is read by Rust's licence census test; locally defer cross-project census to CI.
    patient-administration-system-ui-with-svelte/package.json)
      rust=true
      ui=true
      l_ui=true ;;
    # UI message catalogues are compared by Swift's CatalogueTests and Kotlin's CatalogueTest; locally defer cross-project checks to CI.
    patient-administration-system-ui-with-svelte/src/lib/messages/*)
      ui=true
      swift=true
      kotlin=true
      l_ui=true ;;
    patient-administration-system-ui-with-svelte/*.md | patient-administration-system-ui-with-svelte/*/*.md)
      ui=true
      l_ui=true
      l_docs=true ;;
    patient-administration-system-ui-with-svelte/*)
      ui=true
      l_ui=true ;;
    # Rust workspace crates (server, domain, hl7v2, migrations, load, frontend).
    patient-administration-system-with-rust/*.md | patient-administration-system-with-rust/*/*.md | \
    patient-administration-system-frontend/*.md | patient-administration-system-frontend/*/*.md)
      rust=true
      l_rust=true
      l_docs=true ;;
    patient-administration-system-with-rust/* | patient-administration-system-frontend/*)
      rust=true
      l_rust=true ;;
    # iOS app resources are compared by Kotlin's CatalogueTest; locally defer cross-project check to CI.
    patient-administration-system-mobile-app-with-swift/Sources/PASMobileCore/Resources/*)
      swift=true
      kotlin=true
      l_swift=true ;;
    patient-administration-system-mobile-app-with-swift/*.md | patient-administration-system-mobile-app-with-swift/*/*.md)
      swift=true
      l_swift=true
      l_docs=true ;;
    patient-administration-system-mobile-app-with-swift/*)
      swift=true
      l_swift=true ;;
    patient-administration-system-mobile-app-with-kotlin/*.md | patient-administration-system-mobile-app-with-kotlin/*/*.md)
      kotlin=true
      l_kotlin=true
      l_docs=true ;;
    patient-administration-system-mobile-app-with-kotlin/*)
      kotlin=true
      l_kotlin=true ;;
    # Documents and config that no build or project test reads: docs checks them.
    *.md | spec/* | agents/* | docs/* | governance/* | podman/* | examples/* | \
    llms.txt | llms.json | CITATION.cff | CODEOWNERS | .markdownlint* | lychee.toml)
      l_docs=true ;;
    # justfile, workflows, or any unknown path sets everything.
    *)
      rust=true
      ui=true
      swift=true
      kotlin=true
      l_rust=true
      l_ui=true
      l_swift=true
      l_kotlin=true
      l_docs=true
      l_script_tests=true ;;
  esac
done

case "$mode" in
  ci)
    echo "rust=$rust"
    echo "ui=$ui"
    echo "swift=$swift"
    echo "kotlin=$kotlin"
    ;;
  local)
    out=""
    [ "$l_rust" = true ] && out="$out rust"
    [ "$l_ui" = true ] && out="$out ui"
    [ "$l_swift" = true ] && out="$out swift"
    [ "$l_kotlin" = true ] && out="$out kotlin"
    [ "$l_docs" = true ] && out="$out docs"
    printf '%s\n' "${out# }"
    ;;
  script-tests)
    echo "$l_script_tests"
    ;;
esac
