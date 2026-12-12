#!/usr/bin/env bash
# Tests of scripts/check-scheduled-runs.sh with a fake `gh`: no network.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
fake="$(mktemp -d -t pas-fake-gh.XXXXXX)"
trap 'rm -rf "$fake"' EXIT
# The fake answers for every workflow with the line in $FAKE_GH_LINE, or fails when FAKE_GH_FAIL is set.
cat >"$fake/gh" <<'SH'
#!/usr/bin/env bash
[[ -n "${FAKE_GH_FAIL:-}" ]] && exit 1
printf '%b' "${FAKE_GH_LINE:-}"
SH
chmod +x "$fake/gh"
failures=0
expect() { # expect <description> <wanted exit> <FAKE_GH_LINE> [FAKE_GH_FAIL]
  local got
  CHECK_SCHEDULED_GH="$fake/gh" FAKE_GH_LINE="$3" FAKE_GH_FAIL="${4:-}" "$here/check-scheduled-runs.sh" >/dev/null 2>&1
  got=$?
  if [[ "$got" == "$2" ]]; then echo "ok    $1"; else echo "FAIL  $1: exit $got, wanted $2"; failures=$((failures + 1)); fi
}
expect "every last run passed" 0 'completed\tsuccess\t2026-12-12T00:00:00Z\thttps://example.invalid/1\n'
expect "a failed run fails the check" 1 'completed\tfailure\t2026-12-12T00:00:00Z\thttps://example.invalid/1\n'
expect "a cancelled run fails the check" 1 'completed\tcancelled\t2026-12-12T00:00:00Z\thttps://example.invalid/1\n'
expect "a run still going is not a failure" 0 'in_progress\t\t2026-12-12T00:00:00Z\thttps://example.invalid/1\n'
expect "a workflow never run is not a failure" 0 ''
expect "GitHub that cannot be asked is exit 2" 2 '' yes
got=0; CHECK_SCHEDULED_GH="$fake/no-such-gh" "$here/check-scheduled-runs.sh" >/dev/null 2>&1 || got=$?
if [[ "$got" == 2 ]]; then echo "ok    a missing gh is exit 2"; else echo "FAIL  a missing gh is exit 2: exit $got"; failures=$((failures + 1)); fi
if (( failures )); then echo "$failures failed"; exit 1; fi
echo "all passed"
