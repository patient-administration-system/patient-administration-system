#!/usr/bin/env bash
# demo.sh: a walk through the headline ADT flow against a running server.
#
# Needs the server (default http://localhost:8080) on a database that `pas-seed` has filled with the demo ward and
# beds. The PAS holds no people: a patient is an id from person-service. Set PERSON_ID to a real one; without it
# the script uses a made-up id, which is enough for the bed movements (the PAS only stores the id) but means
# nothing for anything that reads the person from person-service (letters, patient search).
#
#   cargo run --bin pas-migrate -- up && cargo run --bin pas-seed && cargo run --release &
#   ./demo.sh
#
# When the API requires tokens (PAS_REQUIRE_AUTH=true), the script sends the one `scripts/dev-auth.sh` keeps
# fresh (TOKEN_FILE, default ../.dev-auth/service.token), or TOKEN if you set it.
# For an appointment instead of a bed, see ./demo-appointment.sh.

set -euo pipefail

BASE="${BASE:-http://localhost:8080}"
JQ="${JQ:-jq -C}"
JQR="jq -r"
PERSON_ID="${PERSON_ID:-$(uuidgen | tr 'A-Z' 'a-z')}"
TOKEN_FILE="${TOKEN_FILE:-$(dirname "$0")/../.dev-auth/service.token}"

AUTH=()
if [ -n "${TOKEN:-}" ]; then
  AUTH=(-H "authorization: Bearer $TOKEN")
elif [ -r "$TOKEN_FILE" ]; then
  AUTH=(-H "authorization: Bearer $(cat "$TOKEN_FILE")")
fi
# curl with the token, when there is one (the expansion is the form bash 3.2 accepts for an empty array).
call() { curl -sS ${AUTH[@]+"${AUTH[@]}"} "$@"; }

say() { printf "\n\033[1;36m== %s ==\033[0m\n" "$*"; }
get() { call "$BASE$1"; }
# Every step that shows a result uses `jq -e`, which fails when the field is missing: a demo that carried on past an
# error would teach the wrong thing, and scripts/demo-test.sh (run in CI) relies on it.
# post PATH BODY [VERSION]: VERSION goes in If-Match, which a change to an existing admission needs.
post() { call -X POST "$BASE$1" -H 'content-type: application/json' ${3:+-H "if-match: $3"} -d "$2"; }
# A record's current version, from the ETag of its read.
version() { call -o /dev/null -D - "$BASE$1" | tr -d '\r' | awk 'tolower($1) == "etag:" { print $2 }'; }

say "Health"
get /api/health | $JQ '.'

say "The demo ward"
FACILITY_ID=$(get /api/facilities | $JQR '.data[] | select(.code == "DEMO") | .id')
[ -n "$FACILITY_ID" ] || { echo "no DEMO facility: run pas-seed first" >&2; exit 1; }
WARD_ID=$(get "/api/facilities/$FACILITY_ID/wards" | $JQR '.data[] | select(.code == "WARD-A") | .id')
echo "facility_id=$FACILITY_ID ward_id=$WARD_ID person_id=$PERSON_ID"

say "Ward occupancy (before admit)"
get "/api/wards/$WARD_ID/occupancy" | $JQ -e '.data'

say "Beds in the ward"
BEDS=$(get "/api/wards/$WARD_ID/beds" | jq -c '.data | map(select(.status == "available")) | sort_by(.code)')
BED0=$(echo "$BEDS" | $JQR '.[0].id // empty')
BED1=$(echo "$BEDS" | $JQR '.[1].id // empty')
[ -n "$BED1" ] || { echo "need two available beds in WARD-A, found: $BEDS" >&2; exit 1; }
echo "bed0=$BED0 bed1=$BED1"

say "Admit the person to bed0"
ADMIT=$(post /api/admissions "{\"person_id\":\"$PERSON_ID\",\"bed_id\":\"$BED0\"}")
echo "$ADMIT" | $JQ '.'
ADMISSION_ID=$(echo "$ADMIT" | $JQR '.data.admission.id // empty')
[ -n "$ADMISSION_ID" ] || { echo "the admission was refused" >&2; exit 1; }

say "Ward occupancy (after admit)"
get "/api/wards/$WARD_ID/occupancy" | $JQ -e '.data'

say "Transfer to bed1"
post "/api/admissions/$ADMISSION_ID/transfer" "{\"new_bed_id\":\"$BED1\"}" "$(version "/api/admissions/$ADMISSION_ID")" | $JQ -e '.data'

say "Discharge"
post "/api/admissions/$ADMISSION_ID/discharge" '{}' "$(version "/api/admissions/$ADMISSION_ID")" | $JQ -e '.data'

say "Ward occupancy (after discharge)"
get "/api/wards/$WARD_ID/occupancy" | $JQ -e '.data'

say "Beds cleaned, so the demo can run again"
for BED in "$BED0" "$BED1"; do
  call -X PUT "$BASE/api/beds/$BED/status" -H 'content-type: application/json' \
    -H "if-match: $(version "/api/beds/$BED")" -d '{"status":"available"}' | jq -er '.data.status'
done

say "What was recorded about the admission"
get "/api/audit/entity?entity_type=admission&entity_id=$ADMISSION_ID" | $JQ '.data | map({action, entity_type, at})'

printf "\n\033[1;32mdone\033[0m\n"
