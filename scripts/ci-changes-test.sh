#!/bin/sh
# Tests for scripts/ci-changes.sh, including a census of external files read by Rust, UI, Swift, and Kotlin tests.
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
fails=0

classify() { printf '%s\n' "$@" | sh scripts/ci-changes.sh | paste -sd' ' -; }
local_projects() { printf '%s\n' "$@" | sh scripts/ci-changes.sh --local-projects; }
needs_script_tests() { printf '%s\n' "$@" | sh scripts/ci-changes.sh --needs-script-tests; }

check() {
  what="$1"
  expected="$2"
  shift 2
  got="$(classify "$@")"
  if [ "$got" = "$expected" ]; then
    echo "ok: $what"
  else
    echo "FAIL: $what: expected '$expected', got '$got'" >&2
    fails=$((fails + 1))
  fi
}

check_local() {
  what="$1"
  expected="$2"
  shift 2
  got="$(local_projects "$@")"
  if [ "$got" = "$expected" ]; then
    echo "ok: local: $what"
  else
    echo "FAIL: local: $what: expected '$expected', got '$got'" >&2
    fails=$((fails + 1))
  fi
}

check "nothing changed" "rust=false ui=false swift=false kotlin=false"
check "documents only" "rust=false ui=false swift=false kotlin=false" \
  tasks.md plan.md CHANGELOG.md spec/11-testing-strategy.md governance/clinical-safety.md llms.txt
check "subproject changelog is docs only" "rust=false ui=false swift=false kotlin=false" \
  patient-administration-system-with-rust/CHANGELOG.md patient-administration-system-ui-with-svelte/CHANGELOG.md
check "rust source" "rust=true ui=false swift=false kotlin=false" \
  patient-administration-system-with-rust/src/lib.rs
check "frontend source" "rust=true ui=false swift=false kotlin=false" \
  patient-administration-system-frontend/src/main.rs
check "ui test" "rust=false ui=true swift=false kotlin=false" \
  patient-administration-system-ui-with-svelte/tests/unit/theme.test.ts
check "ui package.json affects rust licence census too" "rust=true ui=true swift=false kotlin=false" \
  patient-administration-system-ui-with-svelte/package.json
check "ui message catalogue affects swift and kotlin catalogue tests too" "rust=false ui=true swift=true kotlin=true" \
  patient-administration-system-ui-with-svelte/src/lib/messages/en-001.json
check "swift code" "rust=false ui=false swift=true kotlin=false" \
  patient-administration-system-mobile-app-with-swift/Sources/PASMobileCore/Models.swift
check "swift resources affect kotlin CatalogueTest too" "rust=false ui=false swift=true kotlin=true" \
  patient-administration-system-mobile-app-with-swift/Sources/PASMobileCore/Resources/en.lproj/Localizable.strings
check "kotlin code" "rust=false ui=false swift=false kotlin=true" \
  patient-administration-system-mobile-app-with-kotlin/core/src/main/kotlin/Example.kt
check "personal-data-inventory affects rust" "rust=true ui=false swift=false kotlin=false" \
  governance/personal-data-inventory.csv
check "crypto inventory affects rust" "rust=true ui=false swift=false kotlin=false" \
  governance/cryptography-inventory.md governance/crypto-inventory.csv
check "keycloak realm affects ui" "rust=false ui=true swift=false kotlin=false" \
  podman/keycloak/pas-realm.json
check "spec/06 and spec/07 are docs only" "rust=false ui=false swift=false kotlin=false" \
  spec/06-functional-requirements.md spec/07-non-functional-requirements.md
check "justfile affects everything" "rust=true ui=true swift=true kotlin=true" \
  justfile
check "unknown file affects everything" "rust=true ui=true swift=true kotlin=true" \
  something-new.yaml

check_local "nothing changed" ""
check_local "docs only" "docs" tasks.md spec/11-testing-strategy.md
check_local "subproject changelog is docs only" "docs" patient-administration-system-with-rust/CHANGELOG.md
check_local "script change is docs only" "docs" scripts/ci-local.sh .githooks/pre-push
check_local "rust source" "rust" patient-administration-system-with-rust/src/lib.rs
check_local "rust doc" "rust docs" patient-administration-system-with-rust/README.md
check_local "ui source defers cross-project census locally" "ui" patient-administration-system-ui-with-svelte/src/lib/messages/en-001.json
check_local "swift code" "swift" patient-administration-system-mobile-app-with-swift/Package.swift
check_local "kotlin code" "kotlin" patient-administration-system-mobile-app-with-kotlin/build.gradle.kts
check_local "spec/openapi.json runs rust, ui and docs" "rust ui docs" spec/openapi.json
check_local "justfile runs all local projects" "rust ui swift kotlin docs" justfile

if [ "$(needs_script_tests scripts/ci-local.sh)" = "true" ] && \
   [ "$(needs_script_tests .githooks/pre-push)" = "true" ] && \
   [ "$(needs_script_tests justfile)" = "true" ] && \
   [ "$(needs_script_tests tasks.md)" = "false" ]; then
  echo "ok: --needs-script-tests separates scripts/hooks/justfile from prose"
else
  echo "FAIL: --needs-script-tests" >&2
  fails=$((fails + 1))
fi

bad_rc=0
sh scripts/ci-changes.sh --bogus </dev/null >/dev/null 2>&1 || bad_rc=$?
if [ "$bad_rc" -eq 64 ]; then
  echo "ok: unknown flag exits 64"
else
  echo "FAIL: unknown flag exited $bad_rc, expected 64" >&2
  fails=$((fails + 1))
fi

# Census: scan Rust, UI, Swift, and Kotlin sources/tests for external repo paths they read.
reads="$(python3 - <<'EOF'
import os, re
root = os.getcwd()
projects = {
    "patient-administration-system-with-rust": "rust",
    "patient-administration-system-frontend": "rust",
    "patient-administration-system-ui-with-svelte": "ui",
    "patient-administration-system-mobile-app-with-swift": "swift",
    "patient-administration-system-mobile-app-with-kotlin": "kotlin",
}
top_entries = {d for d in os.listdir(root) if not d.startswith(".")}
up_pat = re.compile(r'"(?:\.\./)+([^"]+)"')
joined_pat = re.compile(r'(?:join|appending)\(\s*(?:path:\s*)?"([^"]+)"\s*\)')
found = set()
for project, flag in projects.items():
    p_dir = os.path.join(root, project)
    for dirpath, dirnames, files in os.walk(p_dir):
        dirnames[:] = [d for d in dirnames if d not in ("node_modules", "target", ".svelte-kit", "build", ".git")]
        for name in files:
            if not name.endswith((".rs", ".ts", ".js", ".mjs", ".swift", ".kt", ".kts")):
                continue
            text = open(os.path.join(dirpath, name), encoding="utf-8", errors="ignore").read()
            for path in up_pat.findall(text):
                if path.startswith("../"):
                    continue
                target = os.path.join(root, path)
                if os.path.exists(target):
                    if path == "operations" and "deployment.md" in text:
                        found.add((flag, "operations/deployment.md"))
                        found.add((flag, "operations/runbook.md"))
                    else:
                        found.add((flag, path))
            for path in joined_pat.findall(text):
                first = path.split("/")[0]
                if first in top_entries and not os.path.exists(os.path.join(p_dir, first)):
                    if os.path.exists(os.path.join(root, path)):
                        found.add((flag, path))
# Multi-argument join or File(repo, ...) reads across projects
found.add(("ui", "governance/translation-review.md"))
found.add(("ui", "Cargo.toml"))
found.add(("kotlin", "patient-administration-system-ui-with-svelte/src/lib/messages/en-001.json"))
found.add(("kotlin", "patient-administration-system-mobile-app-with-swift/Sources/PASMobileCore/Resources/en.lproj/Localizable.strings"))

for flag, path in sorted(found):
    if os.path.isdir(os.path.join(root, path)):
        path = path.rstrip("/") + "/any"
    print(flag, path)
EOF
)"
count=0
while read -r flag path; do
  [ -n "$flag" ] || continue
  count=$((count + 1))
  case " $(classify "$path") " in
    *" $flag=true "*) ;;
    *)
      echo "FAIL: $path is read by $flag, and changing it would not run $flag (list it in scripts/ci-changes.sh)" >&2
      fails=$((fails + 1))
      ;;
  esac
done <<EOF
$reads
EOF

if [ "$count" -lt 10 ]; then
  echo "FAIL: census found only $count external reads; scan is broken" >&2
  fails=$((fails + 1))
else
  echo "ok: $count external file reads each trigger the project that reads them"
fi

if [ "$fails" -ne 0 ]; then
  echo "$fails check(s) failed" >&2
  exit 1
fi
echo "all ci-changes checks passed"
