#!/usr/bin/env bash
# demo-appointment.sh: book one appointment for the development patient, so the portal has something to show.
#
# Needs the server (default http://localhost:8080) on a migrated database, and `jq`. It makes a schedule and a
# free slot a week ahead (FHIR transaction Bundle), books it for the patient (REST), and shows what was recorded.
# Run it twice and it finds the appointment it made the first time instead of booking another.
#
#   ./demo-appointment.sh                                        # API only
#   KEYCLOAK_URL=http://localhost:8180 ./demo-appointment.sh     # and let the realm's `patient` see it when signed in
#
# The PAS holds no people: a patient is an id from person-service. PERSON_ID defaults to the id the development
# Keycloak realm gives its `patient` user (podman/keycloak/pas-realm.json). The portal shows a patient their
# record only after staff have recorded an identity check for the sign-in account (DTAC-9); with KEYCLOAK_URL
# set, this script looks that account up and records the check, as a member of staff would. Development only:
# it signs in to Keycloak with the published development administrator password.
#
# When the API requires tokens (PAS_REQUIRE_AUTH=true), the script sends the one `scripts/dev-auth.sh` keeps
# fresh (TOKEN_FILE, default ../.dev-auth/service.token), or TOKEN if you set it.

set -euo pipefail

BASE="${BASE:-http://localhost:8080}"
PERSON_ID="${PERSON_ID:-00000000-0000-0000-0000-000000000000}"
KEYCLOAK_URL="${KEYCLOAK_URL:-}"
KEYCLOAK_USER="${KEYCLOAK_USER:-patient}"
TOKEN_FILE="${TOKEN_FILE:-$(dirname "$0")/../.dev-auth/service.token}"
DAYS="${DAYS:-7}"
# The clinician the schedule belongs to: a made-up id, as the PAS holds no staff. One clinician cannot be booked
# twice at one time, so a second patient on the same day needs another PRACTITIONER_ID or another DAYS.
PRACTITIONER_ID="${PRACTITIONER_ID:-3fa85f64-5717-4562-b3fc-2c963f66afa6}"
JQ="${JQ:-jq -C}"

command -v jq >/dev/null || { echo "this script needs jq" >&2; exit 1; }

AUTH=()
if [ -n "${TOKEN:-}" ]; then
  AUTH=(-H "authorization: Bearer $TOKEN")
elif [ -r "$TOKEN_FILE" ]; then
  AUTH=(-H "authorization: Bearer $(cat "$TOKEN_FILE")")
fi

say() { printf "\n\033[1;36m== %s ==\033[0m\n" "$*"; }
# api METHOD PATH [BODY]: one call to the PAS, as JSON.
api() {
  curl -sS -X "$1" "$BASE$2" -H 'content-type: application/json' ${AUTH[@]+"${AUTH[@]}"} ${3:+-d "$3"}
}

say "Health"
api GET /api/health | $JQ -e '.data | {status, database}'

say "Has the patient a booked appointment already?"
NOW=$(jq -rn 'now | strftime("%Y-%m-%dT%H:%M:%SZ")')
APPOINTMENT_ID=$(api GET "/api/patients/$PERSON_ID/appointments" |
  jq -r --arg now "$NOW" '[.data[]? | select(.status == "booked" and .start_datetime > $now)] | sort_by(.start_datetime) | .[0].id // empty')

if [ -n "$APPOINTMENT_ID" ]; then
  echo "yes: $APPOINTMENT_ID (nothing new is booked)"
else
  echo "no"

  say "A schedule and one free slot, $DAYS days ahead (POST /fhir, a transaction Bundle)"
  START=$(jq -rn --argjson d "$DAYS" 'now + $d * 86400 | strftime("%Y-%m-%dT10:00:00Z")')
  END=$(jq -rn --argjson d "$DAYS" 'now + $d * 86400 | strftime("%Y-%m-%dT10:20:00Z")')
  BUNDLE=$(jq -n --arg start "$START" --arg end "$END" --arg practitioner "Practitioner/$PRACTITIONER_ID" '{
    resourceType: "Bundle", type: "transaction",
    entry: [
      { fullUrl: "urn:uuid:7f3c1a52-6c1e-4b7e-9a39-0d7a4f6d1e11",
        resource: { resourceType: "Schedule",
          actor: [{ reference: $practitioner }],
          serviceType: [{ concept: { coding: [{ code: "general" }] } }] },
        request: { method: "POST", url: "Schedule" } },
      { resource: { resourceType: "Slot",
          schedule: { reference: "urn:uuid:7f3c1a52-6c1e-4b7e-9a39-0d7a4f6d1e11" },
          status: "free", start: $start, end: $end },
        request: { method: "POST", url: "Slot" } }
    ] }')
  CREATED=$(api POST /fhir "$BUNDLE")
  echo "$CREATED" | $JQ '[.entry[]?.response]'
  SLOT_ID=$(echo "$CREATED" | jq -r '.entry[1].response.location // empty' | sed 's#.*/##')
  [ -n "$SLOT_ID" ] || { echo "the schedule and slot were refused" >&2; exit 1; }

  say "Book the slot for the patient (POST /api/slots/{id}/book)"
  BOOKED=$(api POST "/api/slots/$SLOT_ID/book" "{\"person_id\":\"$PERSON_ID\"}")
  echo "$BOOKED" | $JQ '.data | {id, status, start_datetime, end_datetime, modality, person_id}'
  APPOINTMENT_ID=$(echo "$BOOKED" | jq -r '.data.id // empty')
  [ -n "$APPOINTMENT_ID" ] || { echo "the booking was refused: $BOOKED" >&2; exit 1; }
fi

say "The patient's appointments (GET /api/patients/{id}/appointments)"
api GET "/api/patients/$PERSON_ID/appointments" | $JQ '.data | map({id, status, start_datetime})'

say "What was recorded about the appointment (GET /api/appointments/{id}/history)"
api GET "/api/appointments/$APPOINTMENT_ID/history" | $JQ '.data | map({action, at, kind})'

if [ -n "$KEYCLOAK_URL" ]; then
  say "Record the identity check for the sign-in account \"$KEYCLOAK_USER\" (PUT /api/identity-proofings/{subject})"
  ADMIN=$(curl -sS "$KEYCLOAK_URL/realms/master/protocol/openid-connect/token" \
    -d grant_type=password -d client_id=admin-cli -d username=admin -d password=admin | jq -r '.access_token // empty')
  [ -n "$ADMIN" ] || { echo "could not sign in to Keycloak at $KEYCLOAK_URL as the development administrator" >&2; exit 1; }
  SUBJECT=$(curl -sS "$KEYCLOAK_URL/admin/realms/pas/users?username=$KEYCLOAK_USER&exact=true" \
    -H "authorization: Bearer $ADMIN" | jq -r '.[0].id // empty')
  [ -n "$SUBJECT" ] || { echo "the realm has no user \"$KEYCLOAK_USER\"" >&2; exit 1; }
  api PUT "/api/identity-proofings/$SUBJECT" \
    "{\"person_id\":\"$PERSON_ID\",\"method\":\"in_person\",\"proofed_by\":\"demo-appointment.sh\"}" | $JQ -e '.success'
  api GET "/api/identity-proofings/$SUBJECT/check?person_id=$PERSON_ID" | $JQ -e '.data'
  printf "\nSign in to the UI as %s: \"My appointments\" now shows the booking.\n" "$KEYCLOAK_USER"
else
  printf "\nTo see it in the UI as the patient, run this again with KEYCLOAK_URL set (see the top of this file).\n"
fi

printf "\n\033[1;32mdone\033[0m\n"
