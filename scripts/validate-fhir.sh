#!/usr/bin/env bash
# Validate real responses of the R4 and R5 routes with the official HL7 FHIR validator (NEW-9, NEW-10, QUAL-39).
#
#   scripts/validate-fhir.sh            needs DATABASE_URL (a migrated PostgreSQL) and Java 17 or later
#
# The validator is pinned to one release and its SHA-256 (the value GitHub publishes for the release asset),
# downloaded to $PAS_VALIDATOR_DIR (default ~/.cache/pas-fhir-validator) and checked before it is run. Packages
# (FHIR R4 and R5 core, terminology, the IHE profiles) are fetched by the validator from packages.fhir.org into
# ~/.fhir/packages. Exit status is the validator's: a profile error fails the script.
set -euo pipefail

VERSION=6.10.4
SHA256=1106b9d58f9e363e47bea7c4fc065841e5fc91fe9d062775c3bfdd212bd653cc
DIR="${PAS_VALIDATOR_DIR:-$HOME/.cache/pas-fhir-validator}"
JAR="$DIR/validator_cli-$VERSION.jar"
SAMPLES="$(mktemp -d)"
trap 'rm -rf "$SAMPLES"' EXIT

sha() { if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }

mkdir -p "$DIR"
if [ ! -f "$JAR" ] || [ "$(sha "$JAR")" != "$SHA256" ]; then
  curl -fsSL -o "$JAR" "https://github.com/hapifhir/org.hl7.fhir.core/releases/download/$VERSION/validator_cli.jar"
  [ "$(sha "$JAR")" = "$SHA256" ] || { echo "validator jar does not match the pinned SHA-256" >&2; rm -f "$JAR"; exit 1; }
fi

( cd "$(dirname "$0")/.." && \
  PAS_DUMP_DIR="$SAMPLES" HOSTNAME="${HOSTNAME:-pas-server}" \
  cargo test -p patient-administration-system --test needs_input fhir_samples_dump_test:: -- --ignored --test-threads=1 )

status=0
require_sample() {
  local f="$1"
  [[ -s "$f" ]] || { echo "missing sample: $f" >&2; exit 1; }
}
require_glob() {
  local pattern="$1"
  local matches=()
  shopt -s nullglob
  matches=( $pattern )
  shopt -u nullglob
  (( ${#matches[@]} > 0 )) || { echo "missing samples matching: $pattern" >&2; exit 1; }
  for f in "${matches[@]}"; do
    require_sample "$f"
  done
}

for action in R C U D; do
  require_glob "$SAMPLES/balp-*-$action.json"
done
for f in ihe-find.json ihe-hold.json ihe-book.json ihe-metadata.json \
  wales-Appointment.json wales-Encounter.json wales-ServiceRequest.json; do
  require_sample "$SAMPLES/$f"
done
r5_files=()
for f in metadata Appointment Encounter Slot Schedule Location Coverage Flag Observation Patient Practitioner \
  OperationOutcome-not-found OperationOutcome-bundle; do
  require_sample "$SAMPLES/r5-$f.json"
  r5_files+=("$SAMPLES/r5-$f.json")
done

validate() { # profile-url, files...
  local profile="$1"
  shift
  java -jar "$JAR" "$@" -version 4.0.1 -ig ihe.iti.balp -ig ihe.iti.scheduling -tx n/a ${profile:+-profile "$profile"} || status=1
}
BALP=https://profiles.ihe.net/ITI/BALP/StructureDefinition/IHE.BasicAudit
validate "$BALP.PatientRead"   "$SAMPLES"/balp-*-R.json
validate "$BALP.PatientCreate" "$SAMPLES"/balp-*-C.json
validate "$BALP.PatientUpdate" "$SAMPLES"/balp-*-U.json
validate "$BALP.PatientDelete" "$SAMPLES"/balp-*-D.json
SCHED=https://profiles.ihe.net/ITI/Scheduling/StructureDefinition
validate "$SCHED/ihe-sched-avail-bundle" "$SAMPLES/ihe-find.json" "$SAMPLES/ihe-hold.json" "$SAMPLES/ihe-book.json"
validate "" "$SAMPLES/ihe-metadata.json"
# The Wales exchange (NEW-1): fhir.r4.wales is built on UK Core STU2, which the validator fetches with it.
WALES=https://fhir.nhs.wales/StructureDefinition/DataStandardsWales
for kind in Appointment Encounter ServiceRequest; do
  java -jar "$JAR" "$SAMPLES/wales-$kind.json" -version 4.0.1 -ig fhir.r4.wales#2.4.0 -tx n/a \
    -profile "$WALES-$kind" || status=1
done
# The R5 endpoint (/fhir), against the base R5 resource definitions, no implementation guide (QUAL-39). Each read
# is mapped to R5 in `api/fhir/r5.rs`; every one must validate: the CapabilityStatement, the four scheduling
# reads, a Location, a Coverage, a Patient and a Practitioner, the Flag and Observation searches, and the error
# replies (a read of nothing and a refused Bundle post).
java -jar "$JAR" "${r5_files[@]}" -version 5.0.0 -tx n/a || status=1
exit $status
