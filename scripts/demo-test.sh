#!/usr/bin/env bash
# Run the two demo scripts against a real server, so the tutorials that use them cannot rot unseen (DOC-5).
#
#   DATABASE_URL=postgres://... scripts/demo-test.sh
#
# Needs a migrated database, `jq` and `curl`. It seeds the demo ward (`pas-seed`), starts the server on
# DEMO_PORT (default 8096) in trusted-caller mode, and then:
#
#   1. runs `demo.sh` (admit, transfer, discharge);
#   2. runs `demo-appointment.sh` for a patient nobody has used, which must book;
#   3. runs it again for the same patient, which must find that booking and book nothing;
#   4. with KEYCLOAK_URL set, runs it for the development realm's `patient`, identity check included;
#   5. runs the shell blocks of docs/tutorials/message-templates.md as they are written (all but the one that
#      needs a person service);
#   6. runs a copy of each script with one field it reads renamed, which must fail. A demo that carried on
#      past a missing field would pass here for ever.
#
# PAS_SERVER_BIN and PAS_SEED_BIN name built binaries; without them the script uses `cargo run`.
set -euo pipefail

: "${DATABASE_URL:?DATABASE_URL is not set}"
root="$(cd "$(dirname "$0")/.." && pwd)"
crate="$root/patient-administration-system-with-rust"
port="${DEMO_PORT:-8096}"
base="http://127.0.0.1:$port"
work="$(mktemp -d)"
server=""
cleanup() {
  if [ -n "$server" ]; then kill "$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; fi
  rm -rf "$work"
}
trap cleanup EXIT

if curl -fsS "$base/api/health" >/dev/null 2>&1; then
  echo "port $port is in use: set DEMO_PORT to a free one" >&2
  exit 1
fi

cd "$root"
if [ -n "${PAS_SEED_BIN:-}" ]; then "$PAS_SEED_BIN"; else cargo run --quiet -p patient-administration-system --bin pas-seed; fi

# No token file is read: the server runs without per-user keys, and a stale developer token must not be sent.
export BASE="$base" JQ=jq TOKEN_FILE="$work/no-token"
unset TOKEN

SERVER_HOST=127.0.0.1 SERVER_PORT="$port" PAS_TIMEZONE="${PAS_TIMEZONE:-Europe/Paris}" PAS_RATE_LIMIT_RPM=0 \
  RUST_LOG="${DEMO_RUST_LOG:-warn}" \
  ${PAS_SERVER_BIN:-cargo run --quiet -p patient-administration-system --bin patient-administration-system} \
  >"$work/server.log" 2>&1 &
server=$!
for _ in $(seq 1 300); do
  if curl -fsS "$base/api/health" >/dev/null 2>&1; then break; fi
  if ! kill -0 "$server" 2>/dev/null; then
    echo "the server stopped before it was ready:" >&2
    cat "$work/server.log" >&2
    exit 1
  fi
  sleep 1
done
curl -fsS "$base/api/health" >/dev/null || { echo "the server was not ready in time" >&2; cat "$work/server.log" >&2; exit 1; }

failures=0
# step NAME EXPECTED-TEXT COMMAND...: the command must succeed and its output contain the text.
step() {
  local name="$1" expect="$2"
  shift 2
  if "$@" >"$work/out.txt" 2>&1 && grep -qF -- "$expect" "$work/out.txt"; then
    echo "ok: $name"
  else
    echo "FAILED: $name (wanted success and the text \"$expect\")"
    sed 's/^/    /' "$work/out.txt"
    failures=$((failures + 1))
  fi
}
# must_fail NAME COMMAND...
must_fail() {
  local name="$1"
  shift
  if "$@" >"$work/out.txt" 2>&1; then
    echo "FAILED: $name (it passed, so the demo does not notice a field that has gone)"
    failures=$((failures + 1))
  else
    echo "ok: $name"
  fi
}
new_id() { od -An -N16 -tx1 /dev/urandom | tr -d ' \n' | sed -E 's/^(.{8})(.{4})(.{4})(.{4})(.{12})$/\1-\2-\3-\4-\5/'; }

step "demo.sh admits, transfers and discharges" "done" "$crate/demo.sh"

person="$(new_id)"
clinician="$(new_id)"
step "demo-appointment.sh books for a new patient" "Book the slot for the patient" \
  env PERSON_ID="$person" PRACTITIONER_ID="$clinician" "$crate/demo-appointment.sh"
step "demo-appointment.sh run again books nothing new" "nothing new is booked" \
  env PERSON_ID="$person" PRACTITIONER_ID="$clinician" "$crate/demo-appointment.sh"

if [ -n "${KEYCLOAK_URL:-}" ]; then
  step "demo-appointment.sh records the identity check for the realm's patient" '"proofed": true' \
    env KEYCLOAK_URL="$KEYCLOAK_URL" PRACTITIONER_ID="$(new_id)" "$crate/demo-appointment.sh"
else
  echo "skipped: the Keycloak half of demo-appointment.sh (KEYCLOAK_URL is not set)"
fi

# The message-template guide's own commands (DOC-7): its shell blocks are cut out in order and run as they are
# written, so the guide cannot rot unseen. The fifth block needs a person service and is not run.
guide="$root/docs/tutorials/message-templates.md"
awk -v dir="$work" '
  /^```sh$/ { n++; f = dir "/guide-" n ".sh"; print "set -euo pipefail" > f; on = 1; next }
  /^```$/   { on = 0 }
  on         { print >> f }
' "$guide"
if [ ! -f "$work/guide-5.sh" ] || [ -f "$work/guide-6.sh" ]; then
  echo "the guide no longer has five shell blocks: bring scripts/demo-test.sh up to date with it" >&2
  exit 1
fi
# edit FILE FROM TO: `sed` must change the file, or the step after it proves nothing.
edit() {
  sed "s/$2/$3/" "$1" >"$1.new"
  if cmp -s "$1" "$1.new"; then echo "the text to replace is not in the guide: $2" >&2; exit 1; fi
  mv "$1.new" "$1"
}
# A name nobody has used, so a second run on the same database adds a new message and is not refused.
edit "$work/guide-3.sh" '"name": "clinic_moved"' "\"name\": \"clinic_moved_$(new_id | cut -c1-8)\""
step "guide: the built-in templates are listed" "appointment_reminder" bash "$work/guide-1.sh"
step "guide: a body is costed as a text" '"segments": 1' bash "$work/guide-2.sh"
step "guide: a message is added in every required language" '"cy-001"' bash "$work/guide-3.sh"
template="$(grep -m1 -oE '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}' "$work/out.txt" || true)"
edit "$work/guide-4.sh" '^id=.*' "id=$template"
step "guide: a template is changed with If-Match" "Reply HELP to talk to us." bash "$work/guide-4.sh"

# One renamed field each. `sed` must change the file, or the check proves nothing.
mutant() { # file, from, to
  local out
  out="$work/mutant-$(basename "$1")"
  sed "s/$2/$3/" "$1" >"$out"
  if cmp -s "$1" "$out"; then echo "the text to rename is not in $1: $2" >&2; exit 1; fi
  chmod +x "$out"
  echo "$out"
}
# Both demo.sh renames fail before anyone is admitted, so no bed is left occupied for the next run.
must_fail "demo.sh fails when a bed has no status" \
  "$(mutant "$crate/demo.sh" 'select(\.status == "available")' 'select(.renamed == "available")')"
must_fail "demo.sh fails when a ward has no occupancy" \
  "$(mutant "$crate/demo.sh" '\/occupancy"' '\/renamed"')"
must_fail "demo-appointment.sh fails when the slot has no location" \
  env PERSON_ID="$(new_id)" PRACTITIONER_ID="$(new_id)" "$(mutant "$crate/demo-appointment.sh" 'response\.location' 'response.renamed')"
must_fail "demo-appointment.sh fails when the booking has no id" \
  env PERSON_ID="$(new_id)" PRACTITIONER_ID="$(new_id)" "$(mutant "$crate/demo-appointment.sh" "jq -r '\.data\.id " "jq -r '.data.renamed ")"

if [ "$failures" -ne 0 ]; then
  echo "demo-test: $failures failure(s); the server's log:"
  sed 's/^/    /' "$work/server.log" | tail -40
  exit 1
fi
echo "demo-test: all passed"
