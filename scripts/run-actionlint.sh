#!/usr/bin/env bash
# Run actionlint 1.7.12 without Docker Hub (downloads SHA-256-verified release binary if absent).
set -euo pipefail

VERSION="1.7.12"
if command -v actionlint >/dev/null 2>&1; then
  exec actionlint "$@"
fi

cache_dir="${XDG_CACHE_HOME:-$HOME/.cache}/pas-tools/actionlint-${VERSION}"
bin="${cache_dir}/actionlint"
if [ ! -x "$bin" ]; then
  os="$(uname -s)"
  arch="$(uname -m)"
  case "${os}-${arch}" in
    Linux-x86_64)
      pair="linux_amd64"
      sha="8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8"
      ;;
    Linux-aarch64)
      pair="linux_arm64"
      sha="325e971b6ba9bfa504672e29be93c24981eeb1c07576d730e9f7c8805afff0c6"
      ;;
    Darwin-x86_64)
      pair="darwin_amd64"
      sha="5b44c3bc2255115c9b69e30efc0fecdf498fdb63c5d58e17084fd5f16324c644"
      ;;
    Darwin-arm64)
      pair="darwin_arm64"
      sha="aba9ced2dee8d27fecca3dc7feb1a7f9a52caefa1eb46f3271ea66b6e0e6953f"
      ;;
    *)
      echo "unsupported platform for actionlint download: ${os}-${arch}" >&2
      exit 1
      ;;
  esac
  mkdir -p "$cache_dir"
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  tarball="actionlint_${VERSION}_${pair}.tar.gz"
  curl -fsSL "https://github.com/rhysd/actionlint/releases/download/v${VERSION}/${tarball}" -o "$tmp/$tarball"
  if command -v sha256sum >/dev/null 2>&1; then
    echo "${sha}  $tmp/$tarball" | sha256sum -c - >&2
  else
    echo "${sha}  $tmp/$tarball" | shasum -a 256 -c - >&2
  fi
  tar -xzf "$tmp/$tarball" -C "$cache_dir" actionlint
  chmod 0755 "$bin"
fi

exec "$bin" "$@"
