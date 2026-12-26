#!/usr/bin/env bash
# Build a minimal Debian 13 (trixie) shared base OCI image from signed deb.debian.org packages
# using mmdebstrap + buildah (no Docker or Google registry required).
set -euo pipefail

tag="${1:-localhost/pas-debian-trixie-base:13}"
mirror="${DEBIAN_MIRROR:-https://deb.debian.org/debian}"
suite="${DEBIAN_SUITE:-trixie}"
here="$(cd "$(dirname "$0")" && pwd)"
pkgs="$(grep -vE '^\s*(#|$)' "$here/packages.txt" | paste -sd, -)"

command -v mmdebstrap >/dev/null || { echo "mmdebstrap is required" >&2; exit 1; }
command -v buildah >/dev/null || { echo "buildah is required" >&2; exit 1; }

tmp="$(mktemp -d)"
ctr=""
cleanup() {
  if [ -n "$ctr" ]; then buildah rm "$ctr" >/dev/null 2>&1 || true; fi
  rm -rf "$tmp"
}
trap cleanup EXIT

rootfs_tar="$tmp/rootfs.tar"
mmdebstrap \
  --variant=minbase \
  --components=main \
  --include="$pkgs" \
  "$suite" \
  "$rootfs_tar" \
  "$mirror"

ctr="$(buildah from scratch)"
buildah add "$ctr" "$rootfs_tar" /
buildah config \
  --label "org.opencontainers.image.title=pas-debian-trixie-base" \
  --label "org.opencontainers.image.version=13-${suite}" \
  --label "org.opencontainers.image.source=${mirror}" \
  --env "SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt" \
  "$ctr"
buildah commit --format oci "$ctr" "$tag"
buildah rm "$ctr"
ctr=""

# Smoke test: OS release, CA roots, and dpkg metadata exist.
podman run --rm --network=none --read-only --cap-drop=ALL --security-opt=no-new-privileges "$tag" \
  sh -c 'test -f /etc/os-release && test -f /etc/ssl/certs/ca-certificates.crt && dpkg-query -W ca-certificates'
echo "ok: built and verified $tag"
