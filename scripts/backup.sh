#!/usr/bin/env bash
# Back up the PAS database to a compressed custom-format dump.
#
#   scripts/backup.sh [output-file]
#
# Connection: PGHOST/PGPORT/PGUSER/PGPASSWORD/PGDATABASE as usual, or run inside the compose
# database container with PG_CONTAINER=podman-postgres-1. The dump contains personal data: store
# and transmit it as you would the database.
set -euo pipefail
# The dump holds personal data: readable by its owner only (0600), whatever the caller's umask.
umask 077
out="${1:-pas-$(date -u +%Y%m%dT%H%M%SZ).dump}"
db="${PGDATABASE:-pas}"
user="${PGUSER:-pas}"
container_cmd="${CONTAINER_CMD:-podman}"

out_dir="$(dirname "$out")"
tmp="$(mktemp "$out_dir/.pas-backup.XXXXXX")"
trap 'rm -f "$tmp"' EXIT

if [[ -n "${PG_CONTAINER:-}" ]]; then
  "$container_cmd" exec "$PG_CONTAINER" pg_dump -U "$user" -d "$db" --format=custom --no-owner > "$tmp"
else
  pg_dump -U "$user" --format=custom --no-owner "$db" > "$tmp"
fi
[[ -s "$tmp" ]] || { echo "backup is empty: $out" >&2; exit 1; }
chmod 600 "$tmp"
mv -f "$tmp" "$out"
trap - EXIT
echo "$out ($(wc -c < "$out" | tr -d ' ') bytes)"
