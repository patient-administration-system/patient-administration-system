#!/usr/bin/env bash
# Verify final OCI container images under intended runtime restrictions (spec/containerization-with-podman/index.md, NFR-52, FND-65):
#   - read-only root filesystem, cap-drop=ALL, no-new-privileges, numeric UID/GID 10001:10001
#   - CPU, memory, and PID limits
#   - mounted secret files (*_FILE, mode 0400), never secret env vars
#   - container DNS resolution, PostgreSQL TLS (ssl=on / sslmode=require), persistent volume across DB restart
#   - startup, built-in --healthcheck readiness (no shell/curl), normal HTTP operation, graceful SIGTERM (exit 0)
#
# Usage:
#   scripts/container-test.sh [IMAGE] [--no-pull]
set -euo pipefail

check_migrations() {
  local rows
  rows="$(migrate status)" || return 1
  # pas-migrate status ends every successful listing with a single "ok".
  [[ "$rows" == *$'\nok' ]] || return 1
  rows="${rows%$'\nok'}"
  [[ -n "$rows" ]] && ! grep -Eqv '^applied [0-9]+ ' <<< "$rows"
}

if [ "${1:-}" = --self-test ]; then
  migrate() { printf '%s\n' "$result"; return "$rc"; }
  result=$'applied 1 example\napplied 2 example\nok'
  rc=2
  if check_migrations; then exit 1; fi
  rc=0
  check_migrations
  for result in "" "ok" "applied 1 example" $'pending 1 example\nok' \
    $'applied 1 example\npending 2 example\nok' $'applied 1 example\nok\nok'; do
    if check_migrations; then exit 1; fi
  done
  echo "container-test self-test passed"
  exit 0
fi

image="${1:-pas-server}"
pull_flag=""
if [ "${2:-}" = "--no-pull" ]; then
  pull_flag="--pull=never"
fi
cmd="${CONTAINER_CMD:-podman}"
# Only these temporary 0400 fixtures need ownership mapped to the image UID.
secret_mount=ro,Z
if [[ "${cmd##*/}" == podman ]]; then secret_mount=ro,Z,U; fi
pg_image="public.ecr.aws/docker/library/postgres:19@sha256:a3b48114862b375a73475637947e96ac529f8833eb805f85e9b3c7257e5f03e8"
pg_image="${PAS_TEST_PG_IMAGE:-$pg_image}"
name="pas-container-test-$$"
vol="${name}-pgdata"
tmp="$(mktemp -d)"

cleanup() {
  "$cmd" rm -f -v "$name-ui" "$name-api" "$name-db" >/dev/null 2>&1 || true
  "$cmd" volume rm "$vol" >/dev/null 2>&1 || true
  "$cmd" network rm "$name" >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT

# Generate an ephemeral self-signed TLS cert for PostgreSQL so the server exercises TLS end-to-end.
test_ui() {
  mkdir -p "$tmp/secrets"
  printf 'test-ui-token-value\n' > "$tmp/secrets/api_token"
  chmod 0400 "$tmp/secrets/api_token"
  "$cmd" network create --internal "$name" >/dev/null
  "$cmd" run -d ${pull_flag} --name "$name-ui" --network "$name" \
    --user 10001:10001 \
    --read-only --cap-drop ALL --security-opt no-new-privileges \
    --pids-limit 256 --memory 512m --cpus 1 \
    --tmpfs /tmp:rw,noexec,nosuid,size=64m \
    -v "$tmp/secrets/api_token:/run/secrets/api_token:$secret_mount" \
    -e PAS_API_URL=http://127.0.0.1:8080 \
    -e PAS_API_TOKEN_FILE=/run/secrets/api_token \
    -e PAS_TIMEZONE=Europe/London \
    "$image" >/dev/null

  ready=0
  for _ in $(seq 1 40); do
    if "$cmd" exec "$name-ui" /usr/local/bin/node /app/container-server.mjs --healthcheck >/dev/null 2>&1; then
      ready=1
      break
    fi
    sleep 1
  done
  if [ "$ready" != 1 ]; then
    "$cmd" logs "$name-ui" >&2 || true
    echo "UI container did not pass --healthcheck" >&2
    exit 1
  fi
  "$cmd" stop -t 10 "$name-ui" >/dev/null
  rc="$("$cmd" inspect --format '{{.State.ExitCode}}' "$name-ui")"
  [ "$rc" -eq 0 ] || { echo "UI container exited with $rc after SIGTERM (expected 0)" >&2; exit 1; }
  echo "ok: UI image passed read-only/non-root/secret-mount/healthcheck/SIGTERM checks"
}

if [[ "${3:-$image}" == *ui* ]]; then
  test_ui
  exit 0
fi

if [[ -n "${PAS_OCI_CACHE:-}" && -z "${PAS_TEST_PG_IMAGE:-}" && -z "$pull_flag" ]]; then
  pg_image="$(python3 "$(dirname "$0")/cache-images.py" "$PAS_OCI_CACHE" postgres-19)"
fi
if [[ -n "${PAS_OCI_CACHE:-}" ]]; then pull_flag=--pull=never; fi
mkdir -p "$tmp/secrets"

"$cmd" network create "$name" >/dev/null
"$cmd" volume create "$vol" >/dev/null

# Generate ephemeral TLS cert/key inside the DB container so ownership (postgres:0600) works on macOS and Linux alike.
"$cmd" run -d ${pull_flag} --name "$name-db" --network "$name" \
  --security-opt no-new-privileges \
  --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER --cap-add SETGID --cap-add SETUID \
  --pids-limit 256 --memory 1g --cpus 2 \
  -v "$vol:/var/lib/postgresql" \
  -e POSTGRES_USER=pas -e POSTGRES_PASSWORD=test_only -e POSTGRES_DB=pas \
  --entrypoint bash \
  "$pg_image" -c "
    set -euo pipefail
    if [ ! -s /tmp/server.key ] || [ ! -s /tmp/server.crt ]; then
      openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
        -keyout /tmp/server.key -out /tmp/server.crt \
        -subj /CN=${name}-db -days 1
      chown postgres:postgres /tmp/server.key /tmp/server.crt
      chmod 0600 /tmp/server.key
      chmod 0644 /tmp/server.crt
    fi
    exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tmp/server.crt -c ssl_key_file=/tmp/server.key
  " >/dev/null

# Prepare secret files mounted read-only into the API and migrator (never passed as env secrets).
printf 'postgres://pas:test_only@%s-db:5432/pas?sslmode=require\n' "$name" > "$tmp/secrets/database_url"
printf 'container-test-token-1234567890\n' > "$tmp/secrets/api_token"
printf 'invalid-token\n' > "$tmp/secrets/invalid_token"
chmod 0400 "$tmp/secrets/invalid_token" "$tmp/secrets/database_url" "$tmp/secrets/api_token"

ready=0
for _ in $(seq 1 60); do
  if "$cmd" exec "$name-db" pg_isready -q -h 127.0.0.1 -U pas; then ready=1; break; fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "PostgreSQL did not become ready" >&2; exit 1; }

migrate() {
  "$cmd" run --rm ${pull_flag} --network "$name" \
    --user 10001:10001 \
    --read-only --cap-drop ALL --security-opt no-new-privileges \
    --pids-limit 64 --memory 256m --cpus 1 \
    --tmpfs /tmp:rw,noexec,nosuid,size=32m \
    -v "$tmp/secrets/database_url:/run/secrets/database_url:$secret_mount" \
    -e DATABASE_URL_FILE=/run/secrets/database_url \
    --entrypoint /usr/local/bin/pas-migrate "$image" "$@"
}
migrate up
if ! check_migrations; then echo "migrations are still pending after up" >&2; exit 1; fi
# The image is a release build with no APP_ENV, so this is production: neither command may lose data (NFR-48).
for command in down fresh; do
  if migrate "$command"; then echo "pas-migrate $command ran in production without --database" >&2; exit 1; fi
done

# Restart PostgreSQL to confirm persistent volume storage survives a restart before starting API.
"$cmd" restart "$name-db" >/dev/null
ready=0
for _ in $(seq 1 60); do
  if "$cmd" exec "$name-db" pg_isready -q -h 127.0.0.1 -U pas; then ready=1; break; fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "PostgreSQL did not return after restart" >&2; exit 1; }
if ! check_migrations; then echo "migrations lost across DB restart (volume failed)" >&2; exit 1; fi

"$cmd" run -d ${pull_flag} --name "$name-api" --network "$name" \
  --user 10001:10001 \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  --pids-limit 256 --memory 512m --cpus 1 \
  --tmpfs /tmp:rw,noexec,nosuid,size=64m \
  -v "$tmp/secrets/database_url:/run/secrets/database_url:$secret_mount" \
  -v "$tmp/secrets/api_token:/run/secrets/api_token:$secret_mount" \
  -e DATABASE_URL_FILE=/run/secrets/database_url \
  -v "$tmp/secrets/invalid_token:/run/secrets/invalid_token:$secret_mount" \
  -e API_TOKEN_FILE=/run/secrets/api_token \
  -e PAS_TIMEZONE=Europe/London \
  "$image" >/dev/null

ready=0
for _ in $(seq 1 40); do
  if "$cmd" exec "$name-api" /usr/local/bin/pas --healthcheck /api/health >/dev/null 2>&1; then
    ready=1
    break
  fi
  sleep 1
done
if [ "$ready" != 1 ]; then
  "$cmd" logs "$name-api" >&2 || true
  echo "the server did not become healthy" >&2
  exit 1
fi

# Verify the mounted credential is actually required and can read the database.
if "$cmd" exec -e API_TOKEN_FILE=/run/secrets/invalid_token "$name-api" /usr/local/bin/pas --healthcheck authenticated-read; then
  echo "invalid bearer was accepted" >&2
  exit 1
fi
"$cmd" exec "$name-api" /usr/local/bin/pas --healthcheck authenticated-read
# Confirm graceful SIGTERM shutdown exits 0 (NFR-51).
"$cmd" stop -t 15 "$name-api" >/dev/null
rc="$("$cmd" inspect --format '{{.State.ExitCode}}' "$name-api")"
[ "$rc" -eq 0 ] || { echo "server exited with $rc after SIGTERM (expected 0)" >&2; exit 1; }
echo "ok: server image passed read-only/non-root/secret-mount/DNS/TLS/persistence/healthcheck/SIGTERM checks"
