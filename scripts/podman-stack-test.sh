#!/usr/bin/env bash
# NFR-52 / DEP-18: a healthy realm alone cannot make the browser stack ready.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
bin="$(mktemp -d)"
trap 'rm -rf "$bin"' EXIT
export PATH="$bin:$PATH" PAS_STACK_NAME=fixture
unset PAS_REDIS_CONTAINER PAS_PG_CONTAINER PAS_KC_CONTAINER PAS_OCI_CACHE

cat > "$bin/podman" <<'FAKE'
#!/usr/bin/env bash
case "$*" in
  "container exists "*) exit 1 ;;
  "exec fixture-redis valkey-cli ping") echo "$REPLY_TEXT"; exit "$PING_EXIT" ;;
  "inspect "*) echo false ;;
  "run "*"--name fixture-redis "*) echo "$*" > "$LOG" ;;
esac
FAKE
printf '#!/bin/sh\nexit 0\n' > "$bin/curl"
chmod +x "$bin/podman" "$bin/curl"
LOG="$bin/redis" "$here/podman-stack.sh" up
grep -q -- '--read-only .*--volume /data .*--appendonly yes' "$bin/redis"
REPLY_TEXT=PONG PING_EXIT=0 "$here/podman-stack.sh" wait
for reply in LOADING PONG; do
  rc=0
  if [[ "$reply" == PONG ]]; then rc=1; fi
  if REPLY_TEXT="$reply" PING_EXIT="$rc" "$here/podman-stack.sh" wait 2>"$bin/error"; then
    echo "stack accepted an unavailable Valkey" >&2
    exit 1
  fi
  grep -q 'did not answer PING' "$bin/error"
done
echo "browser stack readiness checks passed"
