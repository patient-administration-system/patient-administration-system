#!/usr/bin/env bash
# The server image stands on its own (FND-65): it migrates an empty PostgreSQL, refuses to empty it again, and serves
# a request that reads the database.
#
#   scripts/container-test.sh [IMAGE]     # default: pas-server, as `just container server` builds it
#
# Uses podman, or CONTAINER_CMD. It starts its own network and containers, with names of their own, and removes them.
set -euo pipefail

cmd="${CONTAINER_CMD:-podman}"
image="${1:-pas-server}"
name="pas-container-test-$$"
url="postgres://pas:test_only@$name-db:5432/pas"

cleanup() {
  "$cmd" rm -f -v "$name-api" "$name-db" >/dev/null 2>&1 || true
  "$cmd" network rm "$name" >/dev/null 2>&1 || true
}
trap cleanup EXIT

"$cmd" network create "$name" >/dev/null
"$cmd" run -d --name "$name-db" --network "$name" \
  -e POSTGRES_USER=pas -e POSTGRES_PASSWORD=test_only -e POSTGRES_DB=pas docker.io/library/postgres:19 >/dev/null

# Over TCP: while the image sets the database up, it answers on its socket only.
ready=0
for _ in $(seq 1 60); do
  if "$cmd" exec "$name-db" pg_isready -q -h 127.0.0.1 -U pas; then ready=1; break; fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "PostgreSQL did not become ready" >&2; exit 1; }

migrate() {
  "$cmd" run --rm --network "$name" -e DATABASE_URL="$url" --entrypoint /usr/local/bin/pas-migrate "$image" "$@"
}
migrate up
if migrate status | grep pending; then echo "migrations are still pending after up" >&2; exit 1; fi
# The image is a release build with no APP_ENV, so this is production: neither command may lose the data.
for command in down fresh; do
  if migrate "$command"; then echo "pas-migrate $command ran in production without --database" >&2; exit 1; fi
done

"$cmd" run -d --name "$name-api" --network "$name" -e DATABASE_URL="$url" "$image" >/dev/null
get() { "$cmd" exec "$name-api" curl -fsS "http://localhost:8080$1"; }
for _ in $(seq 1 30); do
  if get /api/health >/dev/null 2>&1; then
    get "/api/validation-campaigns?limit=1" | grep -q '"data"'
    echo "ok: the image migrated an empty database and served a request from it"
    exit 0
  fi
  sleep 1
done
"$cmd" logs "$name-api" >&2
echo "the server did not become healthy" >&2
exit 1
