#!/usr/bin/env bash
# The local gate (QUAL-42, QUAL-45): fast in-tree smoke/changed gates, or the isolated commit gate.
#
#   scripts/ci-local.sh --smoke                  in-tree cheap-first smoke checks (no Postgres)
#   scripts/ci-local.sh --changed [base]         classify changed files via scripts/ci-changes.sh (defaults to --smoke)
#   scripts/ci-local.sh --quick                  in-tree quick checks (fmt, docs-scripts, ui-quick)
#   scripts/ci-local.sh --list                   list selected gates/jobs without running them
#   scripts/ci-local.sh                          HEAD, all classic jobs in an isolated worktree + scratch DB
#   scripts/ci-local.sh <commit>                 that commit, isolated worktree + scratch DB
#   scripts/ci-local.sh --jobs "rust docs"       a subset of classic jobs
#   scripts/ci-local.sh --check-clock            only the database clock check
#
# In --smoke / --quick mode, gates run in-tree (reusing incremental CARGO_TARGET_DIR, needing no running Postgres),
# stop on the first failure by default (--keep-going overrides), and defer integration binaries (tests/main.rs),
# doctests, rust-db, fhir-validation, deny, restore, UI build/bundle/audit/e2e, and container builds to `just ci`,
# classic `scripts/ci-local.sh`, or GitHub CI.
#
# Bypasses kache compiler shims (unset RUSTC_WRAPPER, CARGO_BUILD_RUSTC_WRAPPER, and CC/CXX/HOST_CC/HOST_CXX if
# referencing *kache*) unless PAS_CI_KEEP_CACHE=1.
#
# PAS_CI_ONLY="rust ui swift kotlin docs" narrows the run to those projects; PAS_CI_ALLOW_SKIP=1 lets skipped
# mobile/UI gates exit 0 instead of 2; PAS_SMOKE_SCRIPT_TESTS=1 forces `just script-tests` in docs smoke.
#
# Classic mode settings: PGHOST (127.0.0.1), PGPORT (5442), PGUSER (pas), PGPASSWORD (pas_dev_password),
# CI_LOCAL_MAX_SKEW (30), CI_LOCAL_DB_CLOCK_CMD.
set -euo pipefail

# When called from a git hook (pre-push), GIT_DIR/GIT_INDEX_FILE/etc. would affect temporary git repos.
unset $(git rev-parse --local-env-vars) 2>/dev/null || true

export PGHOST="${PGHOST:-127.0.0.1}" PGPORT="${PGPORT:-5442}" PGUSER="${PGUSER:-pas}"
export PGPASSWORD="${PGPASSWORD:-pas_dev_password}"
max_skew="${CI_LOCAL_MAX_SKEW:-30}"

jobs="rust rust-db deny ui docs"
jobs_explicit=0
commit=HEAD
clock_only=0
mode=""
list_only=no
changed=no
changed_base=""
fail_fast=""

usage() {
  echo "usage: scripts/ci-local.sh [--smoke | --quick] [--changed [base]] [--list] [--fail-fast | --keep-going] | [--jobs \"...\"] [commit] | --check-clock" >&2
  exit 2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --smoke | --quick)
      [[ -z "$mode" ]] || usage
      mode="$1"
      shift
      ;;
    --changed)
      changed=yes
      if [[ $# -ge 2 ]]; then
        case "$2" in
          -*) ;;
          *) shift; changed_base="$1" ;;
        esac
      fi
      shift
      ;;
    --list)
      list_only=yes
      shift
      ;;
    --fail-fast)
      fail_fast=yes
      shift
      ;;
    --keep-going)
      fail_fast=no
      shift
      ;;
    --jobs)
      [[ $# -ge 2 ]] || usage
      jobs="$2"
      jobs_explicit=1
      shift 2
      ;;
    --check-clock)
      clock_only=1
      shift
      ;;
    -*)
      echo "unknown option: $1" >&2
      exit 2
      ;;
    *)
      commit="$1"
      shift
      ;;
  esac
done

if [[ -z "$mode" ]]; then
  if [[ "$changed" == yes ]]; then
    mode="--smoke"
  else
    mode="--classic"
  fi
fi

if [[ -z "$fail_fast" ]]; then
  if [[ "$mode" == "--smoke" || "$mode" == "--quick" ]]; then
    fail_fast=yes
  else
    fail_fast=no
  fi
fi

if [[ "${PAS_CI_KEEP_CACHE:-}" != "1" ]]; then
  PATH="$(printf '%s' "$PATH" | tr ':' '\n' | grep -v 'kache/shims' | paste -sd: -)"
  export PATH
  unset RUSTC_WRAPPER CARGO_BUILD_RUSTC_WRAPPER CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER CC_KNOWN_WRAPPER_CUSTOM
  case "${CC:-}" in *kache*) unset CC ;; esac
  case "${CXX:-}" in *kache*) unset CXX ;; esac
  case "${HOST_CC:-}" in *kache*) unset HOST_CC ;; esac
  case "${HOST_CXX:-}" in *kache*) unset HOST_CXX ;; esac
fi

root="$(cd "$(dirname "$0")/.." && pwd)"
ui_dir="$root/patient-administration-system-ui-with-svelte"
swift_dir="$root/patient-administration-system-mobile-app-with-swift"
kotlin_dir="$root/patient-administration-system-mobile-app-with-kotlin"
logs="$root/target/ci-local"

only="${PAS_CI_ONLY:-}"
script_tests=false
if [[ "${PAS_SMOKE_SCRIPT_TESTS:-}" == "1" ]]; then
  script_tests=true
fi

collect_worktree_changes() {
  {
    git -C "$root" diff --name-only HEAD 2>/dev/null || true
    git -C "$root" diff --cached --name-only 2>/dev/null || true
    git -C "$root" ls-files --others --exclude-standard 2>/dev/null || true
  } | awk 'NF && !seen[$0]++'
}

if [[ "$changed" == yes ]]; then
  changed_files=""
  changed_scope=""
  if [[ -n "$changed_base" ]]; then
    resolved_base="$changed_base"
    if [[ "$changed_base" == "upstream" ]]; then
      resolved_base="$(git -C "$root" rev-parse --verify '@{upstream}' 2>/dev/null || git -C "$root" merge-base HEAD origin/main 2>/dev/null || true)"
      if [[ -z "$resolved_base" ]]; then
        echo "ci-local: --changed upstream: no @{upstream} or origin/main merge-base found" >&2
        exit 64
      fi
      changed_scope="upstream..HEAD + working tree"
    else
      if ! git -C "$root" cat-file -e "$resolved_base^{commit}" 2>/dev/null; then
        echo "ci-local: --changed: unknown base revision '$changed_base'" >&2
        exit 64
      fi
      changed_scope="$changed_base..HEAD + working tree"
    fi
    changed_files="$({
      git -C "$root" diff --name-only "$resolved_base" HEAD 2>/dev/null || true
      collect_worktree_changes
    } | awk 'NF && !seen[$0]++')"
  else
    wt="$(collect_worktree_changes)"
    if [[ -n "$wt" ]]; then
      changed_files="$wt"
      changed_scope="working tree"
    elif git -C "$root" rev-parse --verify HEAD~1 >/dev/null 2>&1; then
      changed_files="$(git -C "$root" diff --name-only HEAD~1 HEAD | awk 'NF && !seen[$0]++')"
      changed_scope="HEAD~1..HEAD"
    else
      [[ "$list_only" == yes ]] || echo "ci-local: no parent commit (HEAD~1) and working tree is clean; nothing to run." >&2
      exit 0
    fi
  fi

  if [[ -z "$changed_files" ]]; then
    [[ "$list_only" == yes ]] || echo "ci-local: no changed files ($changed_scope); nothing to run locally." >&2
    exit 0
  fi

  if [[ -z "$only" ]]; then
    only="$(printf '%s\n' "$changed_files" | sh "$root/scripts/ci-changes.sh" --local-projects)"
  fi
  if [[ "$script_tests" == false ]]; then
    script_tests="$(printf '%s\n' "$changed_files" | sh "$root/scripts/ci-changes.sh" --needs-script-tests)"
  fi
  if [[ -z "$only" ]]; then
    [[ "$list_only" == yes ]] || echo "ci-local: no local projects affected ($changed_scope); nothing to run." >&2
    exit 0
  fi
  [[ "$list_only" == yes ]] || printf 'ci-local (%s, changed in %s): projects: %s\n' "$mode" "$changed_scope" "$only" >&2
fi

for project in $only; do
  case "$project" in
    rust | ui | swift | kotlin | docs) ;;
    *)
      echo "PAS_CI_ONLY: unknown project '$project' (use rust, ui, swift, kotlin, docs)" >&2
      exit 64
      ;;
  esac
done

project_of() {
  case "$1" in
    rust-*) echo rust ;;
    ui-*) echo ui ;;
    mobile-swift-*) echo swift ;;
    mobile-kotlin-*) echo kotlin ;;
    docs-*) echo docs ;;
    rust | rust-db | deny) echo rust ;;
    ui) echo ui ;;
    docs) echo docs ;;
    *) echo docs ;;
  esac
}

selected() {
  [[ -z "$only" ]] && return 0
  case " $only " in *" $(project_of "$1") "*) return 0 ;; esac
  return 1
}

if [[ "$mode" == "--smoke" || "$mode" == "--quick" ]]; then
  rows=""
  failed=0
  skipped=0
  off=0

  record() {
    rows="$rows$(printf '%-24s %-5s %6s  %s' "$1" "$2" "$3" "$4")
"
    [[ "$list_only" == yes ]] || printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >>"$logs/results.tsv"
  }

  gate() {
    local name="$1" dir="$2" cmd="$3" start result seconds
    if [[ "$list_only" == yes ]]; then
      selected "$name" && printf '%s\n' "$name"
      return 0
    fi
    if [[ "$fail_fast" == yes && "$failed" -gt 0 ]]; then
      return 0
    fi
    if ! selected "$name"; then
      off=$((off + 1))
      record "$name" off - "not in PAS_CI_ONLY"
      return 0
    fi
    printf '%s ... ' "$name" >&2
    start=$(date +%s)
    if (cd "$dir" && bash -euo pipefail -c "$cmd") >"$logs/$name.log" 2>&1; then
      result=pass
    else
      result=FAIL
      failed=$((failed + 1))
    fi
    seconds=$(($(date +%s) - start))
    printf '%s (%ss)\n' "$result" "$seconds" >&2
    record "$name" "$result" "$seconds" ""
    if [[ "$result" == FAIL ]]; then
      tail -20 "$logs/$name.log" >&2 || true
    fi
  }

  skip() {
    local name="$1" why="$2"
    if [[ "$list_only" == yes ]]; then
      selected "$name" && printf '%s\n' "$name"
      return 0
    fi
    if [[ "$fail_fast" == yes && "$failed" -gt 0 ]]; then
      return 0
    fi
    if ! selected "$name"; then
      off=$((off + 1))
      record "$name" off - "not in PAS_CI_ONLY"
      return 0
    fi
    printf '%s ... SKIP: %s\n' "$name" "$why" >&2
    skipped=$((skipped + 1))
    record "$name" SKIP - "$why"
  }

  have_xcode() { command -v xcodebuild >/dev/null 2>&1 && xcodebuild -version >/dev/null 2>&1; }
  have_android() {
    local java_bin
    java_bin="$(command -v java 2>/dev/null || true)"
    [[ -n "$java_bin" ]] || return 1
    if [[ -z "${JAVA_HOME:-}" || ! -x "$JAVA_HOME/bin/java" ]]; then
      export JAVA_HOME="$(cd "$(dirname "$java_bin")/.." && pwd)"
    fi
    if [[ -n "${ANDROID_HOME:-}" && -d "$ANDROID_HOME" ]]; then
      return 0
    elif [[ -d "$HOME/Library/Android/sdk" ]]; then
      export ANDROID_HOME="$HOME/Library/Android/sdk"
      return 0
    elif [[ -d "$HOME/Android/Sdk" ]]; then
      export ANDROID_HOME="$HOME/Android/Sdk"
      return 0
    fi
    return 1
  }
  resolve_lily_swift() {
    if [[ -n "${LILY_SWIFT_PATH:-}" && -d "$LILY_SWIFT_PATH" ]]; then
      return 0
    fi
    local rel="$swift_dir/../../../lilydesignsystem/lily-design-system/lily-design-system-swift"
    if [[ -d "$rel" ]]; then
      return 0
    fi
    if [[ -d "$HOME/git/lilydesignsystem/lily-design-system/lily-design-system-swift" ]]; then
      export LILY_SWIFT_PATH="$HOME/git/lilydesignsystem/lily-design-system/lily-design-system-swift"
      return 0
    fi
    return 1
  }
  resolve_lily_kotlin() {
    if [[ -n "${LILY_KOTLIN_PATH:-}" && -d "$LILY_KOTLIN_PATH" ]]; then
      return 0
    fi
    local rel="$kotlin_dir/../../../lilydesignsystem/lily-design-system/lily-design-system-kotlin"
    if [[ -d "$rel" ]]; then
      return 0
    fi
    if [[ -d "$HOME/git/lilydesignsystem/lily-design-system/lily-design-system-kotlin" ]]; then
      export LILY_KOTLIN_PATH="$HOME/git/lilydesignsystem/lily-design-system/lily-design-system-kotlin"
      return 0
    fi
    return 1
  }

  [[ "$list_only" == yes ]] || { mkdir -p "$logs" && : >"$logs/results.tsv"; }

  if [[ "$mode" == "--quick" ]]; then
    gate rust-fmt "$root" "cargo fmt --all -- --check"
    gate docs-scripts "$root" "just docs-scripts"
    if [[ "$list_only" == yes ]] || [[ -d "$ui_dir/node_modules/.bin" ]]; then
      gate ui-check "$ui_dir" "pnpm run check"
      gate ui-lint "$ui_dir" "pnpm run lint"
    else
      skip ui-check "run pnpm install first"
      skip ui-lint "run pnpm install first"
    fi
  else
    # Stage 1: zero-build formatting, checked-arithmetic grep, crypto inventory, UI lint, docs checks.
    gate rust-fmt "$root" "cargo fmt --all -- --check"
    gate rust-rca "$root" "python3 scripts/check-checked-arithmetic.py"
    gate rust-crypto "$root" "python3 scripts/check-crypto-inventory.py"
    if [[ "$list_only" == yes ]] || [[ -d "$ui_dir/node_modules/.bin" ]]; then
      gate ui-lint "$ui_dir" "pnpm run lint"
    else
      skip ui-lint "run pnpm install first"
    fi
    gate docs-scripts "$root" "just docs-scripts"
    if [[ "$script_tests" == true ]]; then
      gate docs-script-tests "$root" "just script-tests"
    fi

    # Stage 2: single-pass compile/lint/type-check.
    gate rust-clippy "$root" "cargo clippy --workspace --lib --bins -- -D warnings"
    if [[ "$list_only" == yes ]] || [[ -d "$ui_dir/node_modules/.bin" ]]; then
      gate ui-check "$ui_dir" "pnpm run check"
    else
      skip ui-check "run pnpm install first"
    fi

    # Stage 3: fast unit/smoke tests (deferring integration binary tests/main.rs, doctests, DB/browser/containers).
    gate rust-test-smoke "$root" '
      if command -v cargo-nextest >/dev/null 2>&1; then
        cargo nextest run --workspace --lib
      else
        cargo test --workspace --lib
      fi
    '
    if [[ "$list_only" == yes ]] || [[ -d "$ui_dir/node_modules/.bin" ]]; then
      gate ui-unit "$ui_dir" "pnpm test"
    else
      skip ui-unit "run pnpm install first"
    fi
    if [[ "$list_only" == yes ]]; then
      gate mobile-swift-test "$swift_dir" "swift test"
    elif ! have_xcode; then
      skip mobile-swift-test "Xcode is not installed (the iOS app builds on macOS only)"
    elif ! resolve_lily_swift; then
      skip mobile-swift-test "Lily for Swift checkout not found (set LILY_SWIFT_PATH)"
    else
      gate mobile-swift-test "$swift_dir" "swift test"
    fi
    if [[ "$list_only" == yes ]]; then
      gate mobile-kotlin-test "$kotlin_dir" "./gradlew testDebugUnitTest :core:test"
    elif ! have_android; then
      skip mobile-kotlin-test "no java on PATH, or no Android SDK (set ANDROID_HOME)"
    elif ! resolve_lily_kotlin; then
      skip mobile-kotlin-test "Lily for Kotlin checkout not found (set LILY_KOTLIN_PATH)"
    else
      gate mobile-kotlin-test "$kotlin_dir" "./gradlew testDebugUnitTest :core:test"
    fi
  fi

  [[ "$list_only" == no ]] || exit 0

  printf '\n%-24s %-5s %6s  %s\n' gate result secs note
  printf '%s' "$rows"
  if [[ "$failed" -gt 0 ]]; then
    printf '\n%s failed, %s skipped. Logs: target/ci-local/\n' "$failed" "$skipped"
    exit 1
  fi
  if [[ "$skipped" -gt 0 && "${PAS_CI_ALLOW_SKIP:-}" != "1" ]]; then
    printf '\n%s could not run, so this is not a full pass (set PAS_CI_ALLOW_SKIP=1 to accept skips).\n' "$skipped"
    exit 2
  fi
  if [[ "$off" -gt 0 ]]; then
    printf '\nSmoke gates passed on this machine; %s were off (PAS_CI_ONLY="%s"). Integration binary (tests/main.rs), doctests, rust-db, fhir-validation, deny, restore, UI build/bundle/audit/e2e and container builds are deferred to just ci / scripts/ci-local.sh / GitHub CI.\n' "$off" "$only"
  else
    printf '\nSmoke gates passed on this machine. Integration binary (tests/main.rs), doctests, rust-db, fhir-validation, deny, restore, UI build/bundle/audit/e2e and container builds are deferred to just ci / scripts/ci-local.sh / GitHub CI.\n'
  fi
  exit 0
fi

if [[ "$jobs_explicit" -eq 0 && -n "$only" ]]; then
  filtered_jobs=""
  for job in $jobs; do
    if selected "$job"; then
      filtered_jobs="$filtered_jobs $job"
    fi
  done
  jobs="${filtered_jobs# }"
fi

if [[ "$list_only" == yes ]]; then
  for job in $jobs; do
    printf '%s\n' "$job"
  done
  exit 0
fi

database_epoch() {
  if [[ -n "${CI_LOCAL_DB_CLOCK_CMD:-}" ]]; then
    bash -c "$CI_LOCAL_DB_CLOCK_CMD"
  else
    psql -d postgres -Atc 'select floor(extract(epoch from now()))::bigint'
  fi
}

# The database clock less this machine's, in seconds, on stdout; 1 if it cannot be read, 3 if past the limit.
clock_skew() {
  local db host skew
  db="$(database_epoch)" || { echo "could not read the database clock on $PGHOST:$PGPORT" >&2; return 1; }
  host="$(date +%s)"
  skew=$(( db - host ))
  echo "$skew"
  (( ${skew#-} <= max_skew )) || return 3
}

check_clock() {
  local skew code=0
  skew="$(clock_skew)" || code=$?
  if (( code == 1 )); then exit 1; fi
  if (( code == 3 )); then
    echo "refusing to run: the database clock is ${skew}s from this machine's (limit ${max_skew}s)." >&2
    echo "Restart the database's virtual machine, then run again." >&2
    exit 3
  fi
  echo "clock: database and host differ by ${skew}s"
}

check_clock
if (( clock_only )); then exit 0; fi

sha="$(git -C "$root" rev-parse --verify "$commit^{commit}")"
out="$root/target/ci-local"
mkdir -p "$out"
worktree="$(mktemp -d -t pas-ci-local.XXXXXX)"
database="pas_ci_${sha:0:12}_$$"

cleanup() {
  git -C "$root" worktree remove --force "$worktree" 2>/dev/null || rm -rf "$worktree"
  git -C "$root" worktree prune
  psql -d postgres -qc "DROP DATABASE IF EXISTS \"$database\"" 2>/dev/null || true
}
trap cleanup EXIT

git -C "$root" worktree add --quiet --detach "$worktree" "$sha"
psql -d postgres -qc "CREATE DATABASE \"$database\""
export CARGO_TARGET_DIR="$out/build"
# A fresh target for every run: incremental state would only cost disk and cache hits.
export CARGO_INCREMENTAL=0
export DATABASE_URL="postgres://$PGUSER:$PGPASSWORD@$PGHOST:$PGPORT/$database"

results="$(mktemp -t pas-ci-local-results.XXXXXX)"
trap 'cleanup; rm -f "$results"' EXIT
failed=0
started="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
for job in $jobs; do
  if [[ "$fail_fast" == yes && "$failed" -gt 0 ]]; then
    break
  fi
  log="$out/$job.log"
  echo "--- $job"
  from="$(date +%s)"
  # The clock is checked again before the database job: a long build can outlast it (a sleeping laptop, a virtual
  # machine that fell behind), and then a dozen time-window tests fail in a way that looks like the code's fault.
  skew=0 code=0
  if [[ "$job" == rust-db ]]; then skew="$(clock_skew)" || code=$?; fi
  if (( code )); then
    echo "not run: the database clock is ${skew:-unreadable}s from this machine's (limit ${max_skew}s); resync it and run this job again" >"$log"
    status=failed; failed=1
  elif (cd "$worktree" && just "$job") >"$log" 2>&1; then status=passed; else status=failed; failed=1; fi
  took=$(( $(date +%s) - from ))
  printf '%s\t%s\t%s\n' "$job" "$status" "$took" >>"$results"
  echo "    $status in ${took}s"
  if [[ "$status" == failed ]]; then tail -20 "$log" >&2; fi
done

python3 - "$out/$sha.json" "$results" "$sha" "$started" "$(uname -sm)" \
  "$(rustc --version)" "$(cargo --version)" "$(node --version)" "$(pnpm --version)" "$(just --version)" <<'PY'
import json, sys
path, results, sha, started, machine, rustc, cargo, node, pnpm, just = sys.argv[1:]
jobs = []
for line in open(results):
    name, status, seconds = line.rstrip("\n").split("\t")
    jobs.append({"job": name, "status": status, "seconds": int(seconds)})
record = {
    "commit": sha,
    "started": started,
    "machine": machine,
    "tools": {"rustc": rustc, "cargo": cargo, "node": node, "pnpm": pnpm, "just": just},
    "jobs": jobs,
    "total_seconds": sum(j["seconds"] for j in jobs),
    "passed": all(j["status"] == "passed" for j in jobs),
}
json.dump(record, open(path, "w"), indent=2)
print(f"record: {path}")
PY
# Not part of the gate, a reminder: the weekly runs report only on GitHub, and failures there went unseen for three
# weeks in 2026 (scripts/check-scheduled-runs.sh).
if ! "$root/scripts/check-scheduled-runs.sh" >"$out/scheduled.txt" 2>&1; then
  echo "--- warning: a scheduled run failed, or could not be checked (not counted in this gate):"
  cat "$out/scheduled.txt"
fi
exit "$failed"
