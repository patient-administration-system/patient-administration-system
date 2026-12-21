#!/usr/bin/env bash
# Tests of the local gate (clock check, --smoke, --changed, --list, PAS_CI_ONLY) and the deduplicating
# pre-push hook (QUAL-42, QUAL-45). No database or compiler build needed.
set -uo pipefail
unset PAS_CI_ONLY PAS_CI_ALLOW_SKIP PAS_CI_KEEP_CACHE PAS_SMOKE_SCRIPT_TESTS \
  PAS_PRE_PUSH_DRY_RUN PAS_PRE_PUSH_MODE PAS_PRE_PUSH_STAMP PAS_PRE_PUSH_NO_CACHE PAS_PRE_PUSH_RUNNER 2>/dev/null || true
unset $(git rev-parse --local-env-vars) 2>/dev/null || true

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/.." && pwd)"
failures=0

expect() { # expect <description> <wanted exit> <command...>
  local what="$1" want="$2" got; shift 2
  "$@" >/dev/null 2>&1; got=$?
  if [[ "$got" == "$want" ]]; then echo "ok    $what"; else echo "FAIL  $what: exit $got, wanted $want"; failures=$((failures + 1)); fi
}

check_eq() { # check_eq <description> <expected> <actual>
  if [[ "$2" == "$3" ]]; then
    echo "ok    $1"
  else
    echo "FAIL  $1: expected '$2', got '$3'" >&2
    failures=$((failures + 1))
  fi
}

clock() { CI_LOCAL_DB_CLOCK_CMD="$1" "$here/ci-local.sh" --check-clock; }

expect "a clock 74 minutes slow is refused" 3 clock 'echo $(( $(date +%s) - 4440 ))'
expect "a clock 74 minutes fast is refused" 3 clock 'echo $(( $(date +%s) + 4440 ))'
expect "a clock 31 seconds slow is refused" 3 clock 'echo $(( $(date +%s) - 31 ))'
expect "a clock 5 seconds slow passes" 0 clock 'echo $(( $(date +%s) - 5 ))'
expect "a clock that cannot be read stops the run" 1 clock 'exit 1'
expect "an unknown option is refused" 2 "$here/ci-local.sh" --nonsense
expect "the hook is executable" 0 test -x "$root/.githooks/pre-push"

check_eq "PAS_CI_ONLY=rust narrows --smoke --list" \
  "rust-fmt rust-rca rust-crypto rust-clippy rust-test-smoke" \
  "$(PAS_CI_ONLY=rust "$here/ci-local.sh" --smoke --list | paste -sd' ' -)"
check_eq "PAS_CI_ONLY=ui narrows --smoke --list" \
  "ui-lint ui-check ui-unit" \
  "$(PAS_CI_ONLY=ui "$here/ci-local.sh" --smoke --list | paste -sd' ' -)"
check_eq "PAS_CI_ONLY=docs narrows --smoke --list" \
  "docs-scripts" \
  "$(PAS_CI_ONLY=docs "$here/ci-local.sh" --smoke --list | paste -sd' ' -)"
check_eq "PAS_SMOKE_SCRIPT_TESTS=1 adds docs-script-tests" \
  "docs-scripts docs-script-tests" \
  "$(PAS_CI_ONLY=docs PAS_SMOKE_SCRIPT_TESTS=1 "$here/ci-local.sh" --smoke --list | paste -sd' ' -)"
check_eq "PAS_CI_ONLY=swift narrows --smoke --list" \
  "mobile-swift-test" \
  "$(PAS_CI_ONLY=swift "$here/ci-local.sh" --smoke --list | paste -sd' ' -)"
check_eq "PAS_CI_ONLY=kotlin narrows --smoke --list" \
  "mobile-kotlin-test" \
  "$(PAS_CI_ONLY=kotlin "$here/ci-local.sh" --smoke --list | paste -sd' ' -)"
expect "unknown PAS_CI_ONLY project is refused" 64 env PAS_CI_ONLY=bogus "$here/ci-local.sh" --smoke --list

# Throwaway git repo for --changed and pre-push hook tests.
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
repo="$work/repo"
git init -q -b main "$repo"
cd "$repo" || exit 1
[ "$(git rev-parse --absolute-git-dir)" = "$(pwd -P)/.git" ] || { echo "not in throwaway repo" >&2; exit 1; }
git config user.email test@example.invalid
git config user.name test
git config commit.gpgsign false
mkdir -p .githooks scripts
cp "$root/.githooks/pre-push" .githooks/pre-push
cp "$root/scripts/ci-changes.sh" scripts/ci-changes.sh
cp "$root/scripts/ci-local.sh" scripts/ci-local.sh
git add .githooks/pre-push scripts/ci-changes.sh scripts/ci-local.sh
git commit -q -m "setup"

commit() {
  mkdir -p "$(dirname "$1")"
  echo "$2" >>"$1"
  git add "$1"
  git commit -q -m "$2"
  git rev-parse HEAD
}

base="$(commit README.md base)"
git update-ref refs/remotes/origin/main "$base"
docs_sha="$(commit tasks.md docs)"
rust_sha="$(commit patient-administration-system-with-rust/src/lib.rs rust)"
ui_sha="$(commit patient-administration-system-ui-with-svelte/src/app.ts ui)"
swift_sha="$(commit patient-administration-system-mobile-app-with-swift/Package.swift swift)"
kotlin_sha="$(commit patient-administration-system-mobile-app-with-kotlin/build.gradle.kts kotlin)"
sub_cl="$(commit patient-administration-system-with-rust/CHANGELOG.md sub-cl)"
sec_md="$(commit SECURITY.md sec-md)"
zero=0000000000000000000000000000000000000000

check_eq "--changed --list on HEAD~1..HEAD (SECURITY.md -> rust + docs)" \
  "rust-fmt rust-rca rust-crypto docs-scripts rust-clippy rust-test-smoke" \
  "$(bash scripts/ci-local.sh --changed --list | paste -sd' ' -)"
check_eq "--changed <base> --list includes rust, ui, swift, kotlin and docs" \
  "rust-fmt rust-rca rust-crypto ui-lint docs-scripts rust-clippy ui-check rust-test-smoke ui-unit mobile-swift-test mobile-kotlin-test" \
  "$(bash scripts/ci-local.sh --changed "$docs_sha" --list | paste -sd' ' -)"
expect "--changed with unknown base exits 64" 64 bash scripts/ci-local.sh --changed nonexistent-ref

echo "// dirty" >> patient-administration-system-ui-with-svelte/src/app.ts
check_eq "--changed --list prefers dirty working tree over HEAD~1" \
  "ui-lint ui-check ui-unit" \
  "$(bash scripts/ci-local.sh --changed --list | paste -sd' ' -)"
git checkout -- patient-administration-system-ui-with-svelte/src/app.ts

projects() {
  PAS_PRE_PUSH_DRY_RUN=1 sh .githooks/pre-push origin https://example.invalid/repo.git
}

check_eq "hook: documents only" "docs" "$(echo "refs/heads/main $docs_sha refs/heads/main $base" | projects)"
check_eq "hook: subproject changelog is docs only" "docs" "$(echo "refs/heads/main $sub_cl refs/heads/main $kotlin_sha" | projects)"
check_eq "hook: SECURITY.md selects rust and docs" "rust docs" "$(echo "refs/heads/main $sec_md refs/heads/main $sub_cl" | projects)"
check_eq "hook: rust" "rust docs" "$(echo "refs/heads/main $rust_sha refs/heads/main $docs_sha" | projects)"
check_eq "hook: ui" "ui docs" "$(echo "refs/heads/main $ui_sha refs/heads/main $rust_sha" | projects)"
check_eq "hook: rust and ui" "rust ui docs" "$(echo "refs/heads/main $ui_sha refs/heads/main $docs_sha" | projects)"
check_eq "hook: swift" "swift docs" "$(echo "refs/heads/main $swift_sha refs/heads/main $ui_sha" | projects)"
check_eq "hook: kotlin" "kotlin docs" "$(echo "refs/heads/main $kotlin_sha refs/heads/main $swift_sha" | projects)"
check_eq "hook: new branch uses origin/main" "rust ui swift kotlin docs" "$(echo "refs/heads/topic $kotlin_sha refs/heads/topic $zero" | projects)"
check_eq "hook: deleted branch checks nothing" "" "$(echo "(delete) $zero refs/heads/topic $rust_sha" | projects)"
check_eq "hook: nothing new checks nothing" "" "$(echo "refs/heads/main $rust_sha refs/heads/main $rust_sha" | projects)"
check_eq "hook: unknown remote commit checks everything" "rust ui swift kotlin docs" "$(echo "refs/heads/main $rust_sha refs/heads/main 1111111111111111111111111111111111111111" | projects)"
check_eq "hook: two refs at once" "rust ui docs" "$(printf '%s\n' "refs/heads/a $rust_sha refs/heads/a $docs_sha" "refs/heads/b $ui_sha refs/heads/b $rust_sha" | projects)"

# 4-mirror deduplication, delta, fail-retry, dirty-tree, untracked, and mode invalidation tests.
runs_log="$work/runs.log"
fake_runner="$work/fake_runner.sh"
cat >"$fake_runner" <<EOF
#!/bin/sh
printf '%s|%s\n' "\${1:-full}" "\${PAS_CI_ONLY:-}" >>"$runs_log"
[ "\${FAKE_FAIL:-0}" = "0" ]
EOF
chmod +x "$fake_runner"
stamp_file="$work/pre-push.stamp"

run_hook() {
  printf 'refs/heads/main %s refs/heads/main %s\n' "$4" "$3" |
    PAS_PRE_PUSH_RUNNER="sh $fake_runner" PAS_PRE_PUSH_STAMP="$stamp_file" \
    sh .githooks/pre-push "$1" "$2" >/dev/null 2>&1
}

# 1. Four consecutive pushes of the same commit (4 mirrors): runner executes once.
: >"$runs_log"
rm -f "$stamp_file"
for url in https://github.invalid/r.git https://gitlab.invalid/r.git https://codefloe.invalid/r.git https://codeberg.invalid/r.git; do
  run_hook origin "$url" "$docs_sha" "$rust_sha"
done
check_eq "4-mirror push runs gates only once" "1" "$(wc -l <"$runs_log" | tr -d ' ')"
check_eq "default mode is --smoke with rust docs" "--smoke|rust docs" "$(sed -n '1p' "$runs_log")"

# 2. Older mirror requiring ui too runs only missing delta (`ui`).
run_hook origin https://codeberg.invalid/r.git "$rust_sha" "$ui_sha"
check_eq "older-mirror push runs only missing delta" "2" "$(wc -l <"$runs_log" | tr -d ' ')"
check_eq "delta run checks only ui" "--smoke|ui" "$(sed -n '2p' "$runs_log")"

# 3. Failed gate writes no stamp and re-runs on retry.
: >"$runs_log"
rm -f "$stamp_file"
rc=0
printf 'refs/heads/main %s refs/heads/main %s\n' "$rust_sha" "$docs_sha" |
  FAKE_FAIL=1 PAS_PRE_PUSH_RUNNER="sh $fake_runner" PAS_PRE_PUSH_STAMP="$stamp_file" \
  sh .githooks/pre-push origin https://github.invalid/r.git >/dev/null 2>&1 || rc=$?
check_eq "failed runner exits 1" "1" "$rc"
check_eq "failed run writes no stamp" "no" "$([ -e "$stamp_file" ] && echo yes || echo no)"
: >"$runs_log"
run_hook origin https://github.invalid/r.git "$docs_sha" "$rust_sha"
check_eq "retry after failure runs again" "1" "$(wc -l <"$runs_log" | tr -d ' ')"

# 4. Dirtying tracked file invalidates stamp.
echo "// change" >>README.md
run_hook origin https://gitlab.invalid/r.git "$docs_sha" "$rust_sha"
check_eq "dirty tracked file invalidates stamp" "2" "$(wc -l <"$runs_log" | tr -d ' ')"
git checkout -- README.md

# 5. Adding untracked file invalidates stamp.
run_hook origin https://gitlab.invalid/r.git "$docs_sha" "$rust_sha"
check_eq "clean tree re-stamps" "3" "$(wc -l <"$runs_log" | tr -d ' ')"
echo "temp" >untracked.txt
run_hook origin https://codefloe.invalid/r.git "$docs_sha" "$rust_sha"
check_eq "untracked file invalidates stamp" "4" "$(wc -l <"$runs_log" | tr -d ' ')"
rm -f untracked.txt

# 6. Switching mode invalidates smoke stamp.
run_hook origin https://github.invalid/r.git "$docs_sha" "$rust_sha"
check_eq "re-stamped smoke" "5" "$(wc -l <"$runs_log" | tr -d ' ')"
PAS_PRE_PUSH_MODE=quick run_hook origin https://github.invalid/r.git "$docs_sha" "$rust_sha"
check_eq "mode change invalidates stamp" "6" "$(wc -l <"$runs_log" | tr -d ' ')"
check_eq "quick mode passes --quick" "--quick|rust docs" "$(sed -n '6p' "$runs_log")"

# 7. PAS_PRE_PUSH_NO_CACHE=1 bypasses stamp.
PAS_PRE_PUSH_MODE=quick PAS_PRE_PUSH_NO_CACHE=1 run_hook origin https://github.invalid/r.git "$docs_sha" "$rust_sha"
check_eq "PAS_PRE_PUSH_NO_CACHE=1 bypasses stamp" "7" "$(wc -l <"$runs_log" | tr -d ' ')"

# 8. PAS_PRE_PUSH_MODE=off skips runner.
PAS_PRE_PUSH_MODE=off run_hook origin https://github.invalid/r.git "$docs_sha" "$rust_sha"
check_eq "PAS_PRE_PUSH_MODE=off skips runner" "7" "$(wc -l <"$runs_log" | tr -d ' ')"

if (( failures )); then echo "$failures failed"; exit 1; fi
echo "all passed"
