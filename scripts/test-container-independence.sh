#!/usr/bin/env bash
# Execute all 4 steps of "Test independence" in spec/containerization-with-podman/index.md:
#   1. Block Docker and Google registries; build and test pas-server and pas-ui with Podman.
#   2. Repeat builds with --no-cache --pull=never --network=none --build-arg OFFLINE=1.
#   3. Export OCI archives + SBOM + SLSA v1.0 provenance + Ed25519 signatures, transfer to a separate
#      verification directory with an independently trusted allowed_signers file, confirm tamper rejection,
#      verify authentic bundle, podman load, and run smoke tests with --pull=never.
#   4. Write JSON + Markdown report recording passed checks, skipped checks, and remaining upstream flags.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
report_dir="${root}/target"
mkdir -p "$report_dir"
tmp="$(mktemp -d)"
cleanup() { rm -rf "$tmp"; }
trap cleanup EXIT

version="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$root/patient-administration-system-with-rust/Cargo.toml" | head -n1)"
revision="$(GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)"

# Step 1: Block Docker and Google registries explicitly.
cat > "$tmp/registries.conf" <<'EOF'
unqualified-search-registries = []

[[registry]]
location = "docker.io"
blocked = true

[[registry]]
location = "registry-1.docker.io"
blocked = true

[[registry]]
location = "gcr.io"
blocked = true

[[registry]]
location = "mirror.gcr.io"
blocked = true

[[registry]]
location = "pkg.dev"
blocked = true

[[registry]]
location = "asia.gcr.io"
blocked = true

[[registry]]
location = "eu.gcr.io"
blocked = true

[[registry]]
location = "us.gcr.io"
blocked = true
EOF

step1_skipped=""
if [ "$(uname -s)" = "Linux" ]; then
  export CONTAINERS_REGISTRIES_CONF="$tmp/registries.conf"
  for blocked in docker.io/library/alpine:latest gcr.io/distroless/static-debian12:latest; do
    if podman pull "$blocked" >/dev/null 2>&1; then
      echo "FAIL: blocked registry pull succeeded for $blocked" >&2
      exit 1
    fi
  done
  echo "ok [1/4]: Docker and Google registries actively blocked"
else
  step1_skipped="daemon-side CONTAINERS_REGISTRIES_CONF block check skipped on remote Podman client ($(uname -s)); enforced on Linux runners and via --add-host sinkholing + check-containers.py"
  echo "skip [1/4]: $step1_skipped"
fi

add_hosts=(
  --add-host docker.io:127.0.0.1
  --add-host registry-1.docker.io:127.0.0.1
  --add-host gcr.io:127.0.0.1
  --add-host mirror.gcr.io:127.0.0.1
)

# Build online (without Docker/Google) to populate cache mounts.
podman build --format oci "${add_hosts[@]}" \
  -f "$root/patient-administration-system-with-rust/Containerfile" \
  --build-arg "VERSION=$version" --build-arg "REVISION=$revision" \
  -t localhost/pas-server:indep "$root"

podman build --format oci "${add_hosts[@]}" \
  -f "$root/patient-administration-system-ui-with-svelte/Containerfile" \
  --build-arg "VERSION=$version" --build-arg "REVISION=$revision" \
  -t localhost/pas-ui:indep "$root/patient-administration-system-ui-with-svelte"

"$root/scripts/container-test.sh" localhost/pas-server:indep
"$root/scripts/container-test.sh" localhost/pas-ui:indep
echo "ok [1/4]: Podman builds and runtime tests succeeded with Docker/Google blocked"

# Step 2: Offline rebuild with cached inputs and external network disabled.
podman build --format oci --no-cache --pull=never --network=none --build-arg OFFLINE=1 \
  -f "$root/patient-administration-system-with-rust/Containerfile" \
  --build-arg "VERSION=$version" --build-arg "REVISION=$revision" \
  -t localhost/pas-server:indep-offline "$root"

podman build --format oci --no-cache --pull=never --network=none --build-arg OFFLINE=1 \
  -f "$root/patient-administration-system-ui-with-svelte/Containerfile" \
  --build-arg "VERSION=$version" --build-arg "REVISION=$revision" \
  -t localhost/pas-ui:indep-offline "$root/patient-administration-system-ui-with-svelte"
echo "ok [2/4]: Offline --network=none rebuilds succeeded for pas-server and pas-ui"

# Step 3: Package, sign, transfer to isolated host dir, verify tamper rejection + authentic bundle, load & smoke test.
ssh-keygen -q -t ed25519 -N "" -f "$tmp/release_key"
principal="pas-release-independence@example.invalid"
mkdir -p "$tmp/trust" "$tmp/transfer-server" "$tmp/transfer-ui" "$tmp/tamper"
printf '%s %s\n' "$principal" "$(cat "$tmp/release_key.pub")" > "$tmp/trust/allowed_signers"

python3 "$root/scripts/container-release.py" package \
  --image localhost/pas-server:indep-offline \
  --out-dir "$tmp/transfer-server" \
  --name pas-server --version "$version" \
  --key "$tmp/release_key" --principal "$principal" \
  --revision "$revision" --source "https://github.com/patient-administration-system/patient-administration-system"

python3 "$root/scripts/container-release.py" package \
  --image localhost/pas-ui:indep-offline \
  --out-dir "$tmp/transfer-ui" \
  --name pas-ui --version "$version" \
  --key "$tmp/release_key" --principal "$principal" \
  --revision "$revision" --source "https://github.com/patient-administration-system/patient-administration-system"

# Negative test: tampered provenance must be rejected.
cp -r "$tmp/transfer-server/"* "$tmp/tamper/"
printf ' ' >> "$tmp/tamper/pas-server-${version}.intoto.jsonl"
if python3 "$root/scripts/container-release.py" verify \
  --bundle-dir "$tmp/tamper" --allowed-signers "$tmp/trust/allowed_signers" --principal "$principal" >/dev/null 2>&1; then
  echo "FAIL: tampered release bundle unexpectedly verified" >&2
  exit 1
fi

python3 "$root/scripts/container-release.py" verify \
  --bundle-dir "$tmp/transfer-server" --allowed-signers "$tmp/trust/allowed_signers" --principal "$principal"
python3 "$root/scripts/container-release.py" verify \
  --bundle-dir "$tmp/transfer-ui" --allowed-signers "$tmp/trust/allowed_signers" --principal "$principal"

podman load -i "$tmp/transfer-server/pas-server-${version}.oci.tar" >/dev/null
podman load -i "$tmp/transfer-ui/pas-ui-${version}.oci.tar" >/dev/null

"$root/scripts/container-test.sh" localhost/pas-server:indep-offline --no-pull
"$root/scripts/container-test.sh" localhost/pas-ui:indep-offline --no-pull
echo "ok [3/4]: Verified OCI archives, rejected tampering, loaded offline, and passed smoke tests with --pull=never"

# Step 4: Write structured report.
python3 - "$report_dir/container-independence-report.json" "$report_dir/container-independence-report.md" "$version" "$revision" "$step1_skipped" <<'EOF'
import datetime, json, sys
from pathlib import Path

json_out, md_out, version, revision, skipped_note = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5]
skipped = [skipped_note] if skipped_note else []
report = {
    "timestamp": datetime.datetime.now(datetime.timezone.utc).isoformat().replace("+00:00", "Z"),
    "version": version,
    "revision": revision,
    "checks": [
        {"step": 1, "name": "block docker/google registries & build/test with Podman", "status": "passed" if not skipped else "partial"},
        {"step": 2, "name": "offline --no-cache --pull=never --network=none rebuild", "status": "passed"},
        {"step": 3, "name": "sign, transfer, tamper-reject, verify, load, and smoke test (--pull=never)", "status": "passed"},
        {"step": 4, "name": "report generated", "status": "passed"},
    ],
    "skipped": skipped,
    "remaining_upstream_dependencies": [
        "public.ecr.aws/docker/library/postgres:19 mirrors docker-library/postgres (alternative: podman/postgres/Containerfile)",
        "ghcr.io/project-zot/zot:v2.1.24 manifest annotation references gcr.io/distroless/base-nossl-debian13 (alternative: static Go build into FROM scratch)"
    ],
}
json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
lines = [
    "# Container Independence Report",
    "",
    f"- Timestamp: `{report['timestamp']}`",
    f"- Version: `{version}`",
    f"- Revision: `{revision}`",
    "",
    "## Checks",
    "",
    *[f"- [{c['status']}] Step {c['step']}: {c['name']}" for c in report["checks"]],
    "",
    "## Skipped",
    "",
    *(report["skipped"] or ["- None"]),
    "",
    "## Remaining flagged upstream dependencies",
    "",
    *[f"- {d}" for d in report["remaining_upstream_dependencies"]],
    "",
]
md_out.write_text("\n".join(lines), encoding="utf-8")
print(f"ok [4/4]: wrote {json_out} and {md_out}")
EOF
