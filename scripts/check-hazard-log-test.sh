#!/usr/bin/env bash
# SAFE-2 and SAFE-6: run the actual recipe against a two-commit push.
set -euo pipefail
# Git hooks may have set GIT_DIR and GIT_INDEX_FILE for the caller's repository.
while IFS= read -r name; do unset "$name"; done < <(git rev-parse --local-env-vars)
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
git init -q "$work"
mkdir -p "$work/scripts" "$work/governance"
cp justfile "$work/"
cp scripts/check-hazard-log.py "$work/scripts/"
cd "$work"
[[ "$(git rev-parse --absolute-git-dir)" == "$(pwd -P)/.git" ]]
git config user.name test
git config user.email test@example.invalid
git config commit.gpgsign false
git config core.hooksPath /dev/null
log=governance/clinical-safety.md
ledger=governance/hazard-closures.csv
src=patient-administration-system-with-rust/src
mkdir -p "$src"
echo '// first' > "$src/old name.rs"
echo '// second' > "$src/other.rs"
cat > "$log" <<'LOG'
Clinical Safety Officer: not named
Deputy Clinical Safety Officer: not named

| ID | Hazard | Tests | Status |
|---|---|---|---|
| H-01 | first | none | open |
| H-02 | second | none | open |

| ID | Code |
|---|---|
| H-01 | `src/old name.rs` |
| H-02 | `src/other.rs` |
LOG
echo 'hazard,reason,residual_likelihood,residual_severity,evidence,closed_by,closed_by_role,submitted_by,at,log_version,note' > "$ledger"
git add .
git commit -qm base
base="$(git rev-parse HEAD)"
# No predecessor on the first push. An unavailable real base must fail instead.
first="$(just hazards 0000000000000000000000000000000000000000)"
grep -Fq 'H-02: src/other.rs' <<<"$first"
if just hazards missing-base >result 2>&1; then echo 'missing base passed' >&2; exit 1; fi
git mv "$src/old name.rs" "$src/new name.rs"
sed 's/old name/new name/' "$log" > next
mv next "$log"
git commit -qam 'move a control'
git commit --allow-empty -qm 'unrelated last commit'

report="$(just hazards "$base")"
grep -Fq 'H-01:' <<<"$report"
grep -Fq 'src/old name.rs' <<<"$report"
grep -Fq 'src/new name.rs' <<<"$report"
if grep -Fq 'H-02:' <<<"$report"; then exit 1; fi

# An edited record still leaves the log open, so only the history check can detect it.
echo 'H-01,reopened,,,,Reviewer,,,2026-12-28T09:00:00Z,,control changed' >> "$ledger"
git commit -qam 'append a record'
just hazards "$base" >/dev/null
base="$(git rev-parse HEAD)"
sed 's/control changed/control corrected/' "$ledger" > next
mv next "$ledger"
git commit -qam 'edit a past record'
git commit --allow-empty -qm 'unrelated last commit'
if just hazards "$base" >result 2>&1; then echo 'edited closure passed' >&2; exit 1; fi
grep -Fq 'append-only' result

# Lose the main row in the first commit of a push, leaving its code mapping behind.
base="$(git rev-parse HEAD)"
grep -v 'H-02 | second' "$log" > next
mv next "$log"
git commit -qam 'lose the hazard row'
git commit --allow-empty -qm 'unrelated last commit'
if just hazards "$base" >result 2>&1; then echo 'deleted hazard passed' >&2; exit 1; fi
grep -Fq 'H-02 is in the log at the base but not now' result
grep -v 'H-02' "$log" > next
mv next "$log"
if just hazards "$base" >result 2>&1; then echo 'deleted hazard and code mapping passed' >&2; exit 1; fi
grep -Fq 'H-02 is in the log at the base but not now' result
echo 'hazard log git checks passed'
