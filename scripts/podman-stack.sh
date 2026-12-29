#!/usr/bin/env bash
# Manage the local/CI PostgreSQL + Keycloak + Valkey stack using pure rootless Podman
# (no docker-compose delegation required).
#
# Usage:
#   scripts/podman-stack.sh up|wait|down|pg-up
set -euo pipefail

cmd="${1:-up}"
project="${PAS_STACK_NAME:-pas-stack}"
net="${project}-net"
pg_name="${PAS_PG_CONTAINER:-${project}-postgres}"
kc_name="${PAS_KC_CONTAINER:-${project}-keycloak}"
redis_name="${PAS_REDIS_CONTAINER:-${project}-redis}"

pg_port="${PAS_PG_PORT:-5432}"
kc_port="${PAS_KEYCLOAK_PORT:-8180}"
redis_port="${PAS_REDIS_PORT:-6379}"

pg_image="public.ecr.aws/docker/library/postgres:19@sha256:a3b48114862b375a73475637947e96ac529f8833eb805f85e9b3c7257e5f03e8"
kc_image="quay.io/keycloak/keycloak:26.8.4-2@sha256:d6fa62cdbf02f731d58ecc23d26dc90d3696a7bd839d6452189ad19b454bb165"
valkey_image="ghcr.io/valkey-io/valkey:9-alpine@sha256:63acba13b60aa26caba528dd1db935fc635607daf043cd49f76162187059784c"

root="$(cd "$(dirname "$0")/.." && pwd)"

ensure_net() {
  podman network exists "$net" >/dev/null 2>&1 || podman network create "$net" >/dev/null
}

start_pg() {
  ensure_net
  if ! podman container exists "$pg_name"; then
    if [[ -n "${PAS_OCI_CACHE:-}" ]]; then
      pg_image="$(python3 "$root/scripts/cache-images.py" "$PAS_OCI_CACHE" postgres-19)"
    fi
    podman run -d ${PAS_OCI_CACHE:+--pull=never} --name "$pg_name" --network "$net" --network-alias postgres \
      --security-opt no-new-privileges \
      --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER --cap-add SETGID --cap-add SETUID \
      --pids-limit 256 --memory 1g --cpus 2 \
      -e POSTGRES_USER=pas -e POSTGRES_PASSWORD=pas_dev_password -e POSTGRES_DB=pas \
      -p "127.0.0.1:${pg_port}:5432" \
      -v "${root}/podman/postgres/init-keycloak.sql:/docker-entrypoint-initdb.d/init-keycloak.sql:ro,Z" \
      "$pg_image" >/dev/null
  fi
  for _ in $(seq 1 60); do
    if podman exec "$pg_name" pg_isready -q -h 127.0.0.1 -U pas; then return 0; fi
    sleep 1
  done
  echo "PostgreSQL ($pg_name) did not become ready" >&2
  exit 1
}

start_kc() {
  ensure_net
  if ! podman container exists "$kc_name"; then
    podman run -d --name "$kc_name" --network "$net" --network-alias keycloak \
      --user 1000:0 --security-opt no-new-privileges --cap-drop ALL \
      --pids-limit 512 --memory 1g --cpus 2 \
      -e KC_DB=postgres \
      -e KC_DB_URL=jdbc:postgresql://postgres:5432/keycloak \
      -e KC_DB_USERNAME=keycloak \
      -e KC_DB_PASSWORD=keycloak_dev_password \
      -e KC_BOOTSTRAP_ADMIN_USERNAME=admin \
      -e KC_BOOTSTRAP_ADMIN_PASSWORD=admin \
      -p "127.0.0.1:${kc_port}:8080" \
      -v "${root}/podman/keycloak/pas-realm.json:/opt/keycloak/data/import/pas-realm.json:ro,Z" \
      "$kc_image" start-dev --import-realm >/dev/null
  fi
}

start_redis() {
  ensure_net
  if ! podman container exists "$redis_name"; then
    podman run -d --name "$redis_name" --network "$net" --network-alias redis \
      --user 999:1000 --read-only --security-opt no-new-privileges --cap-drop ALL \
      --pids-limit 128 --memory 256m --cpus 1 \
      --volume /data --tmpfs /tmp:rw,noexec,nosuid,size=16m \
      -p "127.0.0.1:${redis_port}:6379" \
      "$valkey_image" valkey-server --appendonly yes >/dev/null
  fi
}

wait_kc() {
  local url="${KEYCLOAK_URL:-http://127.0.0.1:${kc_port}}/realms/pas/.well-known/openid-configuration"
  for _ in $(seq 1 90); do
    if curl -sf "$url" -o /dev/null; then return 0; fi
    sleep 2
  done
  podman logs "$kc_name" >&2 || true
  echo "Keycloak did not become ready at $url" >&2
  exit 1
}

wait_valkey() {
  local response
  for _ in $(seq 1 30); do
    if response="$(podman exec "$redis_name" valkey-cli ping 2>/dev/null)" && [[ "$response" == PONG ]]; then
      return 0
    fi
    [[ "$(podman inspect --format '{{.State.Running}}' "$redis_name")" == true ]] || break
    sleep 1
  done
  echo "Valkey ($redis_name) did not answer PING" >&2
  exit 1
}

case "$cmd" in
  pg-up)
    start_pg
    ;;
  up)
    start_pg
    start_kc
    start_redis
    ;;
  wait)
    wait_valkey
    wait_kc
    ;;
  down)
    podman rm -f -v "$kc_name" "$redis_name" "$pg_name" >/dev/null 2>&1 || true
    podman network rm "$net" >/dev/null 2>&1 || true
    ;;
  *)
    echo "usage: $0 up|wait|down|pg-up" >&2
    exit 64
    ;;
esac
