#!/usr/bin/env bash
# OPS-8: restore Keycloak's database from a fresh backup and prove the restored Keycloak still signs people in.
# Without Keycloak's database nobody can sign in to the PAS, so a PAS restore that cannot bring it back is not a
# recovery.
#
# What it does, touching the running stack only to read from it:
#   1. dumps Keycloak's database from KC_SOURCE_CONTAINER (pg_dump, custom format, mode 0600);
#   2. starts a throwaway PostgreSQL and restores the dump into it;
#   3. starts a throwaway Keycloak on that database, with no realm import and no bootstrap admin, so everything it
#      knows came from the backup;
#   4. signs in as the backup's administrator (KC_ADMIN_USER, KC_ADMIN_PASSWORD) through the master realm's
#      admin-cli client, and compares the number of users in KC_REALM with the source's;
#   5. removes what it started.
# Exit 0: restored and signing in, the counts match. 1: the restored Keycloak does not sign in, or the counts
# differ. 2: the drill itself could not run.
#
#   KC_ADMIN_USER=admin KC_ADMIN_PASSWORD_FILE=~/.kc-admin scripts/keycloak-restore-drill.sh
#
# Settings: KC_SOURCE_CONTAINER (podman-postgres-1), KC_DB (keycloak), KC_DB_USER (keycloak), KC_REALM (pas),
# KC_IMAGE (the compose file's), PG_IMAGE (postgres:19), CONTAINER_CMD (podman), KC_READY_SECONDS (240).
set -uo pipefail
umask 077

engine="${CONTAINER_CMD:-podman}"
source_container="${KC_SOURCE_CONTAINER:-podman-postgres-1}"
kc_db="${KC_DB:-keycloak}"
kc_db_user="${KC_DB_USER:-keycloak}"
realm="${KC_REALM:-pas}"
kc_image="${KC_IMAGE:-quay.io/keycloak/keycloak:26.8.4-2@sha256:d6fa62cdbf02f731d58ecc23d26dc90d3696a7bd839d6452189ad19b454bb165}"
pg_image="${PG_IMAGE:-public.ecr.aws/docker/library/postgres:19@sha256:a3b48114862b375a73475637947e96ac529f8833eb805f85e9b3c7257e5f03e8}"
ready_seconds="${KC_READY_SECONDS:-240}"
admin_user="${KC_ADMIN_USER:-}"

fail() { echo "keycloak restore drill could not run: $*" >&2; exit 2; }
differ() { echo "keycloak restore drill FAILED: $*" >&2; exit 1; }

[[ -n "$admin_user" ]] || fail "KC_ADMIN_USER is not set (the administrator held in the backup)"
if [[ -n "${PAS_OCI_CACHE:-}" && -z "${PG_IMAGE:-}" ]]; then
  pg_image="$(python3 "$(dirname "$0")/cache-images.py" "$PAS_OCI_CACHE" postgres-19)" || fail "cannot load PostgreSQL"
fi
dir="$(mktemp -d -t pas-kc-drill.XXXXXX)" || fail "cannot create a temporary directory"
if [[ -n "${KC_ADMIN_PASSWORD_FILE:-}" ]]; then
  cp "$KC_ADMIN_PASSWORD_FILE" "$dir/password" || fail "cannot read KC_ADMIN_PASSWORD_FILE"
elif [[ -n "${KC_ADMIN_PASSWORD:-}" ]]; then
  printf '%s' "$KC_ADMIN_PASSWORD" > "$dir/password"
else
  rm -rf "$dir"; fail "set KC_ADMIN_PASSWORD_FILE (or KC_ADMIN_PASSWORD)"
fi
tag="pas-kc-drill-$$"
cleanup() {
  "$engine" rm -f -v "$tag-kc" "$tag-pg" > /dev/null 2>&1
  "$engine" network rm "$tag" > /dev/null 2>&1
  rm -rf "$dir"
}
trap cleanup EXIT

started=$(date +%s)
# 1. The backup, and the source's count of users in the realm, read in the same snapshot.
snap_pipe="$dir/snap"
mkfifo "$snap_pipe"
src_psql() { "$engine" exec -i "$source_container" psql -X -U "$kc_db_user" -d "$kc_db" -v ON_ERROR_STOP=1 -q -tA "$@"; }
{ echo "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT pg_export_snapshot();"; cat "$snap_pipe"; echo "COMMIT;"; } \
  | src_psql > "$dir/snapshot" 2>&1 &
holder=$!
for _ in $(seq 1 50); do [[ -s "$dir/snapshot" ]] && break; sleep 0.2; done
snapshot="$(head -1 "$dir/snapshot")"
[[ "$snapshot" =~ ^[0-9A-F-]+$ ]] || { exec 3> "$snap_pipe"; exec 3>&-; fail "no snapshot from $source_container: $(cat "$dir/snapshot")"; }
"$engine" exec "$source_container" pg_dump -U "$kc_db_user" -d "$kc_db" --format=custom --no-owner \
  --snapshot="$snapshot" > "$dir/keycloak.dump" || { exec 3> "$snap_pipe"; exec 3>&-; fail "pg_dump failed"; }
source_users="$(src_psql -c "BEGIN ISOLATION LEVEL REPEATABLE READ; SET TRANSACTION SNAPSHOT '$snapshot'; \
  SELECT count(*) FROM user_entity u JOIN realm r ON r.id = u.realm_id WHERE r.name = '$realm' AND u.service_account_client_link IS NULL; COMMIT;" \
  | grep -E '^[0-9]+$')" || { exec 3> "$snap_pipe"; exec 3>&-; fail "cannot count the source's users"; }
exec 3> "$snap_pipe"; exec 3>&-
wait "$holder"
[[ -s "$dir/keycloak.dump" ]] || fail "the dump is empty"
[[ "$(stat -c %a "$dir/keycloak.dump" 2> /dev/null || stat -f %Lp "$dir/keycloak.dump")" == 600 ]] || differ "the dump was not written mode 0600"

# 2. A throwaway PostgreSQL holding the restore.
"$engine" network create "$tag" > /dev/null || fail "cannot create a network"
"$engine" run -d --name "$tag-pg" --network "$tag" --tmpfs /var/lib/postgresql \
  --security-opt no-new-privileges --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE \
  --cap-add FOWNER --cap-add SETGID --cap-add SETUID --pids-limit 256 --memory 1g --cpus 2 \
  -e POSTGRES_USER="$kc_db_user" -e POSTGRES_PASSWORD=drill \
  -e POSTGRES_DB="$kc_db" "$pg_image" > /dev/null || fail "cannot start PostgreSQL"
# TCP is available only after the temporary initialization server has stopped.
for _ in $(seq 1 90); do
  "$engine" exec "$tag-pg" pg_isready -h 127.0.0.1 -U "$kc_db_user" -d "$kc_db" > /dev/null 2>&1 && break
  sleep 1
done
"$engine" exec -i "$tag-pg" pg_restore -U "$kc_db_user" -d "$kc_db" --no-owner --exit-on-error < "$dir/keycloak.dump" \
  || fail "pg_restore failed"
restored=$(date +%s)

# 3. Keycloak on the restored database: no import and no bootstrap admin, so all it has is the backup.
"$engine" run -d --name "$tag-kc" --network "$tag" -p 127.0.0.1::8080 \
  --user 1000:0 --security-opt no-new-privileges --cap-drop ALL --pids-limit 512 --memory 1g --cpus 2 \
  -e KC_DB=postgres -e KC_DB_URL="jdbc:postgresql://$tag-pg:5432/$kc_db" -e KC_DB_USERNAME="$kc_db_user" \
  -e KC_DB_PASSWORD=drill "$kc_image" start-dev > /dev/null || fail "cannot start Keycloak"
port="$("$engine" port "$tag-kc" 8080 | head -1 | sed 's/.*://')"
[[ -n "$port" ]] || fail "Keycloak has no port"
base="http://127.0.0.1:$port"
up=0
for _ in $(seq 1 "$ready_seconds"); do
  if curl -fs -o /dev/null "$base/realms/$realm"; then up=1; break; fi
  if ! "$engine" container exists "$tag-kc" || [[ "$("$engine" inspect -f '{{.State.Running}}' "$tag-kc")" != true ]]; then
    "$engine" logs --tail 30 "$tag-kc" >&2
    differ "Keycloak stopped on the restored database"
  fi
  sleep 1
done
[[ "$up" == 1 ]] || { "$engine" logs --tail 30 "$tag-kc" >&2; differ "realm $realm did not come up within ${ready_seconds}s"; }

# 4. Sign in as the backup's administrator, and count the realm's users.
token="$(curl -fsS "$base/realms/master/protocol/openid-connect/token" -d grant_type=password -d client_id=admin-cli \
  --data-urlencode "username=$admin_user" --data-urlencode "password@$dir/password" \
  | sed -n 's/.*"access_token":"\([^"]*\)".*/\1/p')"
[[ -n "$token" ]] || differ "the restored Keycloak does not sign in $admin_user"
restored_users="$(curl -fsS -H "Authorization: Bearer $token" "$base/admin/realms/$realm/users/count")" \
  || differ "cannot read the restored realm's users"
[[ "$restored_users" == "$source_users" ]] || differ "realm $realm had $source_users users, the restore has $restored_users"
finished=$(date +%s)
echo "keycloak restore drill passed: realm $realm, $restored_users users, $admin_user signs in; restored in $((restored - started))s, signing in after $((finished - started))s"
