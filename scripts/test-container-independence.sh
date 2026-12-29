#!/usr/bin/env bash
# Execute all 4 steps of "Test independence" in spec/containerization-with-podman/index.md:
#   1. Block Docker and Google registries; build and test pas-server and pas-ui with Podman.
#   2. Repeat builds with --no-cache --pull=never --network=none --build-arg OFFLINE=1.
#   3. Transfer the staged archives to independent signing and restore jobs.
#   4. Report the source state and evidence on the restore host.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
report_dir="${root}/target"
mkdir -p "$report_dir"
tmp="$(mktemp -d)"
cleanup() { rm -rf "$tmp"; }
trap cleanup EXIT

version="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$root/patient-administration-system-with-rust/Cargo.toml" | head -n1)"
revision="$(git -C "$root" rev-parse HEAD)"
transfer="$report_dir/independence"
principal="pas-release-independence@example.invalid"
case "${1:-build}" in
build)
mkdir -p "$transfer"
git -C "$root" status --porcelain > "$transfer/source-status.txt"
printf '%s\n' "$revision" > "$transfer/revision"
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
: > "$transfer/blocks.txt"
if [ "$(uname -s)" = "Linux" ]; then
  export CONTAINERS_REGISTRIES_CONF="$tmp/registries.conf"
  for blocked in docker.io/library/alpine:latest gcr.io/distroless/static-debian12:latest; do
    if podman pull "$blocked" > "$tmp/pull.log" 2>&1; then
      echo "FAIL: blocked registry pull succeeded for $blocked" >&2
      exit 1
    fi
    if ! grep -Eiq 'registry .* blocked|blocked in .*registries.conf' "$tmp/pull.log"; then
      cat "$tmp/pull.log" >&2
      echo "pull failed without evidence of registry blocking" >&2
      exit 1
    fi
    cat "$tmp/pull.log" >> "$transfer/blocks.txt"
  done
  echo "ok [1/4]: Docker and Google registries actively blocked"
else
  step1_skipped="daemon-side CONTAINERS_REGISTRIES_CONF block check skipped on remote Podman client ($(uname -s)); enforced on Linux runners and via --add-host sinkholing + check-containers.py"
  echo "skip [1/4]: $step1_skipped"
fi

online=(--format oci)
offline=(--format oci --no-cache --pull=never --network=none --build-arg OFFLINE=1)
if [[ -n "${PAS_OCI_CACHE:-}" ]]; then
  base="$(python3 "$root/scripts/cache-images.py" "$PAS_OCI_CACHE" debian-trixie-slim)"
  pg="$(python3 "$root/scripts/cache-images.py" "$PAS_OCI_CACHE" postgres-19)"
  export PAS_TEST_PG_IMAGE="$pg"
  online+=(--pull=never --build-arg "BASE_IMAGE=$base")
  offline+=(--build-arg "BASE_IMAGE=$base")
else
  pg="$(python3 -c 'import json; print(next(i["reference"] for i in json.load(open("podman/dependencies.json"))["images"] if i["id"] == "postgres-19"))')"
fi
add_hosts=(
  --add-host docker.io:127.0.0.1
  --add-host registry-1.docker.io:127.0.0.1
  --add-host gcr.io:127.0.0.1
  --add-host mirror.gcr.io:127.0.0.1
)

# Build online (without Docker/Google) to populate cache mounts.
podman build "${online[@]}" "${add_hosts[@]}" \
  -f "$root/patient-administration-system-with-rust/Containerfile" \
  --build-arg "VERSION=$version" --build-arg "REVISION=$revision" \
  -t localhost/pas-server:indep "$root"

podman build "${online[@]}" "${add_hosts[@]}" \
  -f "$root/patient-administration-system-ui-with-svelte/Containerfile" \
  --build-arg "VERSION=$version" --build-arg "REVISION=$revision" \
  -t localhost/pas-ui:indep "$root/patient-administration-system-ui-with-svelte"

"$root/scripts/container-test.sh" localhost/pas-server:indep
"$root/scripts/container-test.sh" localhost/pas-ui:indep
echo "ok [1/4]: Podman builds and runtime tests succeeded with Docker/Google blocked"

# Step 2: Offline rebuild with cached inputs and external network disabled.
podman build "${offline[@]}" \
  -f "$root/patient-administration-system-with-rust/Containerfile" \
  --build-arg "VERSION=$version" --build-arg "REVISION=$revision" \
  -t localhost/pas-server:indep-offline "$root"

podman build "${offline[@]}" \
  -f "$root/patient-administration-system-ui-with-svelte/Containerfile" \
  --build-arg "VERSION=$version" --build-arg "REVISION=$revision" \
  -t localhost/pas-ui:indep-offline "$root/patient-administration-system-ui-with-svelte"
echo "ok [2/4]: Offline --network=none rebuilds succeeded for pas-server and pas-ui"

for kind in server ui; do
  python3 "$root/scripts/container-release.py" stage \
    --image "localhost/pas-$kind:indep-offline" --out-dir "$transfer/$kind" \
    --name "pas-$kind" --version "$version" --revision "$revision" \
    --source "https://github.com/patient-administration-system/patient-administration-system"
done
printf '%s' "$step1_skipped" > "$transfer/skipped"
# Save under a plain local name: `podman load` on the restore runner refuses an archive named by digest.
podman tag "$pg" localhost/pas-drill-postgres:19
podman save --format oci-archive -o "$transfer/postgres.oci.tar" localhost/pas-drill-postgres:19
(cd "$transfer" && shasum -a 256 postgres.oci.tar revision source-status.txt skipped blocks.txt > evidence.sha256)
echo "Build complete. Signing and restore require separate runners."
exit 0
;;
sign)
# This key is for this CI rehearsal only. Deliver its public half independently of the bundles.
ssh-keygen -q -t ed25519 -N "" -f "$tmp/drill"
printf 'signer=%s\n' "$(cat "$tmp/drill.pub")" >> "${GITHUB_OUTPUT:?sign on a separate runner}"
for file in "$transfer"/{server,ui}/*.{digest.txt,cdx.json,intoto.jsonl} "$transfer/evidence.sha256"; do
  ssh-keygen -Y sign -f "$tmp/drill" -n pas-container-release "$file"
done
exit 0
;;
restore)
printf '%s %s\n' "$principal" "${DRILL_SIGNER:?independent drill signer required}" > "$tmp/trust"
ssh-keygen -Y verify -f "$tmp/trust" -I "$principal" -n pas-container-release \
  -s "$transfer/evidence.sha256.sig" < "$transfer/evidence.sha256"
(cd "$transfer" && shasum -a 256 -c evidence.sha256)
[[ "$(cat "$transfer/revision")" == "$revision" ]]
step1_skipped="$(cat "$transfer/skipped")"
images="$(podman images -q)"
[[ -z "$images" ]] || { echo "restore needs an empty image store" >&2; exit 1; }
mkdir "$tmp/tamper"
;;
*) exit 64 ;;
esac

# Negative test: tampered provenance must be rejected.
cp -R "$transfer/server/"* "$tmp/tamper/"
printf ' ' >> "$tmp/tamper/pas-server-${version}.intoto.jsonl"
if python3 "$root/scripts/container-release.py" verify \
  --bundle-dir "$tmp/tamper" --allowed-signers "$tmp/trust" --principal "$principal" >/dev/null 2>&1; then
  echo "FAIL: tampered release bundle unexpectedly verified" >&2
  exit 1
fi

python3 "$root/scripts/container-release.py" verify \
  --bundle-dir "$transfer/server" --allowed-signers "$tmp/trust" --principal "$principal"
python3 "$root/scripts/container-release.py" verify \
  --bundle-dir "$transfer/ui" --allowed-signers "$tmp/trust" --principal "$principal"

# Run the exact image configuration named by the archive, independent of any tags.
load_id() {
  local archive="$1" id
  id="$(python3 - "$archive" <<'PYTHON'
import json, sys, tarfile
with tarfile.open(sys.argv[1]) as tar:
    manifest, = json.load(tar.extractfile("index.json"))["manifests"]
    config = json.load(tar.extractfile("blobs/" + manifest["digest"].replace(":", "/")))["config"]
    print(config["digest"].removeprefix("sha256:"))
PYTHON
  )" || return 1
  podman load -i "$archive" >&2 || return 1
  podman image exists "$id" || return 1
  printf '%s\n' "$id"
}
PAS_TEST_PG_IMAGE="$(load_id "$transfer/postgres.oci.tar")"
export PAS_TEST_PG_IMAGE
for kind in server ui; do
  image="$(load_id "$transfer/$kind/pas-$kind-$version.oci.tar")"
  printf '%s %s\n' "$kind" "$image" >> "$tmp/loaded"
  "$root/scripts/container-test.sh" "$image" --no-pull "$kind"
done
echo "ok [3/4]: Verified OCI archives, rejected tampering, loaded offline, and passed smoke tests with --pull=never"

# Step 4: Write structured report.
python3 - "$report_dir/container-independence-report.json" "$report_dir/container-independence-report.md" "$version" "$revision" "$step1_skipped" "$transfer" "$tmp/loaded" <<'EOF'
import datetime, json, sys
from pathlib import Path

json_out, md_out, version, revision, skipped_note = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5]
skipped = [skipped_note] if skipped_note else []
report = {
    "timestamp": datetime.datetime.now(datetime.timezone.utc).isoformat().replace("+00:00", "Z"),
    "version": version,
    "revision": revision,
    "source_status": (Path(sys.argv[6]) / "source-status.txt").read_text(),
    "registry_blocks": (Path(sys.argv[6]) / "blocks.txt").read_text().splitlines(),
    "loaded": Path(sys.argv[7]).read_text().splitlines(),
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
