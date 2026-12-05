#!/usr/bin/env bash
# Measure which TLS key exchange PostgreSQL negotiates (NFR-39), on a throwaway server in its own container.
# It touches no other container, volume or database, and removes its own on exit.
#
#   scripts/check-pg-tls-groups.sh
#
# Shows: (1) PostgreSQL 18's default ssl_groups does not offer the hybrid X25519MLKEM768; (2) with it set, an
# OpenSSL 3.5 client negotiates it; (3) the project's own database client (sqlx, held on ring: PQC-2) cannot,
# shown by a server that takes nothing but the hybrid. When (3) stops being true this script fails: update the
# inventory and close PQC-2.
set -euo pipefail
cd "$(dirname "$0")/.."
engine="${CONTAINER_CMD:-podman}"
image="${PG_IMAGE:-docker.io/library/postgres:18}"
name="pas-pqc-pg-$$"
trap '"$engine" rm -f -v "$name" >/dev/null 2>&1 || true' EXIT

"$engine" run -d --name "$name" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=throwaway --entrypoint bash "$image" -c '
  openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost -keyout /tmp/k.pem -out /tmp/c.pem 2>/dev/null
  chown postgres /tmp/k.pem /tmp/c.pem && chmod 600 /tmp/k.pem
  exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tmp/c.pem -c ssl_key_file=/tmp/k.pem' >/dev/null

# Over TCP: the entrypoint's first, temporary server listens on the socket only.
for _ in $(seq 1 120); do
  "$engine" exec "$name" pg_isready -q -h 127.0.0.1 -U postgres && break
  sleep 0.5
done
"$engine" exec "$name" pg_isready -q -h 127.0.0.1 -U postgres

sql() { "$engine" exec "$name" psql -qtA -U postgres -c "$1"; }
set_groups() {
  sql "ALTER SYSTEM SET ssl_groups = '$1'" >/dev/null
  sql "SELECT pg_reload_conf()" >/dev/null
  sleep 1
}
hybrid() {
  "$engine" exec "$name" sh -c 'openssl s_client -starttls postgres -connect 127.0.0.1:5432 -tls1_3 \
    -groups X25519MLKEM768 </dev/null 2>&1' | grep -q 'Negotiated TLS1.3 group: X25519MLKEM768'
}

echo "default ssl_groups: $(sql 'SHOW ssl_groups')"
if hybrid; then echo "FAIL: the default already offers the hybrid; update the guidance"; exit 1; fi
echo "ok: the default does not offer X25519MLKEM768"

set_groups 'X25519MLKEM768:X25519:prime256v1'
hybrid || { echo "FAIL: the hybrid was not negotiated with ssl_groups set"; exit 1; }
echo "ok: with ssl_groups set, X25519MLKEM768 is negotiated"

port="$("$engine" port "$name" 5432/tcp | head -1 | sed 's/.*://')"
url="postgres://postgres:throwaway@127.0.0.1:$port/postgres?sslmode=require"
client() { DATABASE_URL="$url" cargo run -q -p patient-administration-system-migrations --bin pas-migrate -- status >/dev/null 2>&1; }
client || { echo "FAIL: the project's database client did not connect over TLS with a classical group on offer"; exit 1; }
echo "ok: the project's database client connects over TLS"

set_groups 'X25519MLKEM768'
hybrid || { echo "FAIL: a hybrid-only server did not take an OpenSSL client"; exit 1; }
if client; then
  echo "FAIL: the project's database client negotiated the hybrid; PQC-2 can be closed"; exit 1
fi
echo "ok (a known gap, PQC-2): the project's database client has no hybrid; its connection is classical"
