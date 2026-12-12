#!/usr/bin/env bash
# Did the last scheduled run of each workflow pass? (QUAL-18, PERF-2, EU-5 (f))
#
# The weekly fuzz, mutation and load runs report only on GitHub, and nobody is told when one fails: from 21 November
# to 6 December 2026 the mutation and load runs failed every week and nobody noticed. This prints the latest scheduled
# run of every workflow that has a `schedule:` trigger, and exits 1 when one of them failed. The local gate prints it
# after its jobs as a warning (it does not fail the gate: a scheduled failure is rarely the commit's fault).
#
#   scripts/check-scheduled-runs.sh          exit 0 all passed (or not yet run), 1 one failed, 2 could not ask GitHub
#
# CHECK_SCHEDULED_GH replaces `gh` (scripts/check-scheduled-runs-test.sh uses it). It asks GitHub; it changes nothing.
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
gh_cmd="${CHECK_SCHEDULED_GH:-gh}"
if ! command -v "${gh_cmd%% *}" >/dev/null 2>&1; then
  echo "scheduled runs: not checked (no ${gh_cmd%% *})" >&2
  exit 2
fi
failed=0
for wf in "$root"/.github/workflows/*.yml; do
  grep -q '^  schedule:' "$wf" || continue
  name="$(basename "$wf")"
  line="$($gh_cmd run list --workflow "$name" --event schedule --limit 1 \
    --json conclusion,status,createdAt,url --jq '.[] | [.status, .conclusion, .createdAt, .url] | @tsv' 2>/dev/null)" || {
    echo "scheduled runs: could not ask GitHub about $name" >&2
    exit 2
  }
  if [[ -z "$line" ]]; then echo "none yet  $name"; continue; fi
  IFS=$'\t' read -r status conclusion created url <<<"$line"
  if [[ "$status" != completed ]]; then echo "running   $name ($created)"; continue; fi
  case "$conclusion" in
    success|skipped|neutral) echo "ok        $name ($created)" ;;
    *) echo "FAILED    $name ($created, $conclusion): $url"; failed=1 ;;
  esac
done
exit "$failed"
