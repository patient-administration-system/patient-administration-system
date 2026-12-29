#!/usr/bin/env bash
# Scan the signed archive bytes, independent of mutable tags or the current checkout.
set -euo pipefail
: "${ALLOWED_SIGNERS:?Set the independently provisioned release signer list}"
principal="${SIGNER_PRINCIPAL:-release@patient-administration-system.invalid}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
printf '%s\n' "$ALLOWED_SIGNERS" > "$tmp/trust"
tag="$(gh release view --json tagName --jq .tagName)"
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
for image in server-amd64 server-arm64 ui-amd64 ui-arm64; do
  kind="${image%-*}"
  dir="$tmp/$image"
  prefix="pas-$image-${tag#v}"
  gh release download "$tag" --pattern "$prefix.*" --dir "$dir"
  python3 scripts/container-release.py verify --bundle-dir "$dir" --expected-prefix "$prefix" \
    --allowed-signers "$tmp/trust" --principal "$principal"
  min=400
  if [[ "$kind" == ui ]]; then min=5; fi
  scripts/scan-container.sh "$dir/$prefix.oci.tar" --sbom-path "$dir/$prefix.cdx.json" \
    --min-os-pkgs 1 --min-app-pkgs "$min"
done
