#!/usr/bin/env bash
# Print path to Trivy >= 0.77.0, downloading the SHA-256-verified release tarball from GitHub Releases if absent.
set -euo pipefail

VERSION="0.77.0"
if command -v trivy >/dev/null 2>&1; then
  found="$(trivy --version 2>/dev/null | head -n1 | awk '{print $2}' | sed 's/^v//')"
  if [ -n "$found" ] && [ "$(printf '%s\n%s\n' "$VERSION" "$found" | sort -V | head -n1)" = "$VERSION" ]; then
    command -v trivy
    exit 0
  fi
fi

cache_dir="${XDG_CACHE_HOME:-$HOME/.cache}/pas-tools/trivy-${VERSION}"
bin="${cache_dir}/trivy"
if [ -x "$bin" ]; then
  echo "$bin"
  exit 0
fi

os="$(uname -s)"
arch="$(uname -m)"
case "${os}-${arch}" in
  Linux-x86_64)
    os_arch="Linux-64bit"
    sha="c9504e6ff8184b91e8e7266c84ad8538f76347f1e5488e07cb083855883cd9a6"
    ;;
  Linux-aarch64)
    os_arch="Linux-ARM64"
    sha="fd74c0251b136a68532f1cdbe38c3a52c2da1b4f11b0b81f643babfbc36ca595"
    ;;
  Darwin-arm64)
    os_arch="macOS-ARM64"
    sha="83a0ed9b360e31c07b9bdfed3dadea0136f83fbe3b7f6f57112b2aa033783c5"
    ;;
  *)
    echo "unsupported platform for trivy download: ${os}-${arch}" >&2
    exit 1
    ;;
esac

mkdir -p "$cache_dir"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
tarball="trivy_${VERSION}_${os_arch}.tar.gz"
curl -fsSL "https://github.com/aquasecurity/trivy/releases/download/v${VERSION}/${tarball}" -o "$tmp/$tarball"
if command -v sha256sum >/dev/null 2>&1; then
  echo "${sha}  $tmp/$tarball" | sha256sum -c - >&2
else
  echo "${sha}  $tmp/$tarball" | shasum -a 256 -c - >&2
fi
tar -xzf "$tmp/$tarball" -C "$cache_dir" trivy
chmod 0755 "$bin"
echo "$bin"
