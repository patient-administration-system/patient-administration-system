#!/usr/bin/env bash
# Scan an OCI container image (and its embedded CycloneDX SBOM) with Trivy using ghcr.io/aquasecurity/*
# databases (never mirror.gcr.io). Verifies non-zero OS + application package coverage before trusting
# a zero-finding report, blocks fixable HIGH/CRITICAL vulnerabilities and KEVs, and validates any
# unfixable exception against governance/container-vulnerability-exceptions.json.
#
# Usage:
#   scripts/scan-container.sh <image-or-oci-tar> [--sbom-path /path/to/sbom.cdx.json] [--min-app-pkgs N] [--min-os-pkgs N] [--report out.json]
#   scripts/scan-container.sh --self-test
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
exceptions_file="${PAS_VULN_EXCEPTIONS:-$root/governance/container-vulnerability-exceptions.json}"

evaluate_report() {
  python3 - "$1" "$2" "$3" "$4" "$5" <<'EOF'
import datetime, json, sys
from pathlib import Path

img_report = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
sbom_report = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8")) if sys.argv[2] else {"Results": []}
exc_path = Path(sys.argv[3])
min_os = int(sys.argv[4])
min_app = int(sys.argv[5])

exc_data = json.loads(exc_path.read_text(encoding="utf-8")) if exc_path.exists() else {"exceptions": []}
today = datetime.date.today()
active_exceptions = {}
for item in exc_data.get("exceptions", []):
    for key in ("id", "package", "reason", "owner", "mitigation", "expires_on"):
        if not item.get(key):
            print(f"ERROR: exception missing required field '{key}': {item}", file=sys.stderr)
            sys.exit(1)
    exp = datetime.date.fromisoformat(item["expires_on"])
    if exp <= today:
        print(f"ERROR: expired container vulnerability exception {item['id']} ({item['expires_on']})", file=sys.stderr)
        sys.exit(1)
    active_exceptions[(item["id"], item["package"])] = item

os_ids = set()
app_ids = set()
findings = []

def collect(report, source_label):
    for res in report.get("Results") or []:
        rtype = res.get("Class") or ""
        pkgs = res.get("Packages") or []
        if rtype in ("os-pkgs", "lang-pkgs"):
            ids = os_ids if rtype == "os-pkgs" else app_ids
            for pkg in pkgs:
                name = pkg.get("Name")
                if name:
                    ids.add((name, pkg.get("Version") or ""))
        for v in res.get("Vulnerabilities") or []:
            findings.append((source_label, v))

collect(img_report, "image")
collect(sbom_report, "sbom")
os_pkgs, app_pkgs = len(os_ids), len(app_ids)

print(f"coverage: os_pkgs={os_pkgs} (min {min_os}), app_pkgs={app_pkgs} (min {min_app})")
if os_pkgs < min_os:
    print(f"ERROR: OS package scanner coverage too low ({os_pkgs} < {min_os}); refusing zero-finding pass", file=sys.stderr)
    sys.exit(1)
if app_pkgs < min_app:
    print(f"ERROR: application package scanner coverage too low ({app_pkgs} < {min_app}); refusing zero-finding pass", file=sys.stderr)
    sys.exit(1)

blocking = []
reviewed = []
for src, v in findings:
    sev = (v.get("Severity") or "").upper()
    vid = v.get("VulnerabilityID") or ""
    pkg = v.get("PkgName") or ""
    fixed = (v.get("FixedVersion") or "").strip()
    is_kev = bool(v.get("KEV") or v.get("IsKEV"))
    if is_kev:
        blocking.append(f"[{src}] KEV {vid} in {pkg} ({sev})")
    elif sev in ("HIGH", "CRITICAL"):
        if fixed:
            blocking.append(f"[{src}] fixable {sev} {vid} in {pkg} (fixed in {fixed})")
        elif (vid, pkg) in active_exceptions:
            reviewed.append(f"[{src}] excepted unfixable {sev} {vid} in {pkg}")
        else:
            blocking.append(f"[{src}] unreviewed unfixable {sev} {vid} in {pkg} (record in governance/container-vulnerability-exceptions.json)")

for r in reviewed:
    print(f"WARNING: {r}", file=sys.stderr)
if blocking:
    for b in blocking:
        print(f"BLOCKED: {b}", file=sys.stderr)
    sys.exit(1)
print(f"ok: scan gate passed ({len(findings)} total finding(s), 0 blocking, {len(reviewed)} excepted)")
EOF
}

if [ "${1:-}" = "--self-test" ]; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  cat > "$tmp/exc.json" <<'EOF'
{"exceptions": [{"id": "CVE-2099-0001", "package": "demo", "reason": "no fix yet", "owner": "maintainer", "mitigation": "not reachable", "expires_on": "2099-01-01"}]}
EOF
  cat > "$tmp/empty.json" <<'EOF'
{"Results": []}
EOF
  if evaluate_report "$tmp/empty.json" "" "$tmp/exc.json" 1 1 >/dev/null 2>&1; then
    echo "FAIL: empty coverage must fail" >&2; exit 1
  fi
  cat > "$tmp/fixable.json" <<'EOF'
{"Results": [{"Class": "os-pkgs", "Packages": [{"Name": "a"}], "Vulnerabilities": [{"VulnerabilityID": "CVE-2026-1", "PkgName": "a", "Severity": "HIGH", "FixedVersion": "1.2"}]}]}
EOF
  if evaluate_report "$tmp/fixable.json" "" "$tmp/exc.json" 1 0 >/dev/null 2>&1; then
    echo "FAIL: fixable HIGH must block" >&2; exit 1
  fi
  cat > "$tmp/ok.json" <<'EOF'
{"Results": [{"Class": "os-pkgs", "Packages": [{"Name": "musl"}], "Vulnerabilities": [{"VulnerabilityID": "CVE-2099-0001", "PkgName": "demo", "Severity": "HIGH", "FixedVersion": ""}]}, {"Class": "lang-pkgs", "Packages": [{"Name": "axum"}]}]}
EOF
  evaluate_report "$tmp/ok.json" "" "$tmp/exc.json" 1 1 >/dev/null
  cat > "$tmp/three.json" <<'EOF'
{"Results":[{"Class":"lang-pkgs","Packages":[{"Name":"a"},{"Name":"b"},{"Name":"c"}]}]}
EOF
  if evaluate_report "$tmp/three.json" "$tmp/three.json" "$tmp/exc.json" 0 5 >/dev/null 2>&1; then
    echo "FAIL: duplicate packages counted twice" >&2; exit 1
  fi
  sed 's/"b"/"d"/;s/"c"/"e"/' "$tmp/three.json" > "$tmp/extra.json"
  evaluate_report "$tmp/three.json" "$tmp/extra.json" "$tmp/exc.json" 0 5 >/dev/null
  echo "scan-container self-test passed"
  exit 0
fi

target="${1:?usage: scan-container.sh <image-or-oci-tar> [options]}"
shift
sbom_path=""
min_os=1
min_app=1
report_out=""

while [ $# -gt 0 ]; do
  case "$1" in
    --sbom-path) sbom_path="$2"; shift 2 ;;
    --min-os-pkgs) min_os="$2"; shift 2 ;;
    --min-app-pkgs) min_app="$2"; shift 2 ;;
    --report) report_out="$2"; shift 2 ;;
    *) echo "unknown option: $1" >&2; exit 64 ;;
  esac
done

trivy_bin="$("$root/scripts/ensure-trivy.sh")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

archive="$target"
if [ ! -f "$target" ]; then
  archive="$tmp/image.oci.tar"
  podman save --format oci-archive -o "$archive" "$target"
fi

# Always unpack the OCI archive into a directory: Trivy 0.77 scans pure OCI layouts natively as directories.
mkdir -p "$tmp/oci"
tar -xf "$archive" -C "$tmp/oci"

# Extract embedded SBOM from image layers when not explicitly supplied.
if [ -z "$sbom_path" ]; then
  for blob in "$tmp/oci/blobs/sha256/"*; do
    [ -f "$blob" ] || continue
    if ! tar -tf "$blob" > "$tmp/entries" 2>/dev/null; then continue; fi
    if found="$(grep -m 1 'usr/share/sbom/.*\.cdx\.json$' "$tmp/entries")"; then
      mkdir -p "$tmp/sbom"
      (tar -xzf "$blob" -C "$tmp/sbom" "$found" 2>/dev/null || tar -xf "$blob" -C "$tmp/sbom" "$found")
      sbom_path="$tmp/sbom/$found"
      break
    fi
  done
fi

db_flags=(
  --config "$root/trivy.yaml"
  --db-repository ghcr.io/aquasecurity/trivy-db:2
  --java-db-repository ghcr.io/aquasecurity/trivy-java-db:1
  --skip-version-check
)
if [ "${PAS_SCAN_OFFLINE:-0}" = "1" ]; then
  db_flags+=(--skip-db-update --offline-scan)
fi

"$trivy_bin" image "${db_flags[@]}" --list-all-pkgs --format json --output "$tmp/image-report.json" --input "$tmp/oci"
sbom_report=""
if [ -n "$sbom_path" ] && [ -f "$sbom_path" ]; then
  "$trivy_bin" sbom "${db_flags[@]}" --list-all-pkgs --format json --output "$tmp/sbom-report.json" "$sbom_path"
  sbom_report="$tmp/sbom-report.json"
fi

if [ -n "$report_out" ]; then
  cp "$tmp/image-report.json" "$report_out"
fi

evaluate_report "$tmp/image-report.json" "$sbom_report" "$exceptions_file" "$min_os" "$min_app"
