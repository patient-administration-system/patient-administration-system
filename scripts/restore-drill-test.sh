#!/usr/bin/env bash
# The restore drill must not pass when it compared nothing (AUD-6): stand-in database commands make each
# side's query fail, come back empty or differ, and the drill's exit status is checked (0 identical,
# 1 different, 2 the drill could not run). No database needed.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
bin="$(mktemp -d -t pas-drill-test.XXXXXX)"
trap 'rm -rf "$bin"' EXIT

cat > "$bin/psql" <<'FAKE'
#!/usr/bin/env bash
db="" sql=""
while [[ $# -gt 0 ]]; do
  case "$1" in -d) db="$2"; shift ;; -c) sql="$2"; shift ;; -v) shift ;; esac
  shift
done
if [[ -z "$sql" ]]; then # the transaction that holds the exported snapshot, fed on stdin
  echo "00000001-00000001-1"; cat > /dev/null; exit 0
fi
case "$sql" in
  *"CREATE DATABASE"* | *"DROP DATABASE"*) exit 0 ;;
  *"SET TRANSACTION SNAPSHOT"*) answer="$FAKE_SOURCE" ;;
  *) answer="$FAKE_RESTORED" ;;
esac
case "$answer" in
  error) echo "ERROR: stand-in failure" >&2; exit 1 ;;
  empty) exit 0 ;;
  *) echo "$answer" ;;
esac
FAKE
printf '#!/usr/bin/env bash\necho stand-in-dump\n' > "$bin/pg_dump"
printf '#!/usr/bin/env bash\nexit 0\n' > "$bin/pg_restore"
chmod +x "$bin/psql" "$bin/pg_dump" "$bin/pg_restore"

failed=0
check() { # name, source answer, restored answer, expected exit status
  local status=0
  PATH="$bin:$PATH" PG_CONTAINER="" RESTORE_DRILL_TAMPER="" FAKE_SOURCE="$2" FAKE_RESTORED="$3" \
    "$here/restore-test.sh" > /dev/null 2>&1 || status=$?
  if [[ "$status" == "$4" ]]; then echo "ok: $1"; else echo "FAILED: $1 (exit $status, expected $4)"; failed=1; fi
}
check "identical contents pass" "patients 2 123" "patients 2 123" 0
check "different contents fail" "patients 2 123" "patients 2 456" 1
check "a restored copy with no tables is a difference" "patients 2 123" empty 1
check "a failed source query is not a pass" error "patients 2 123" 2
check "a failed restored query is not a pass" "patients 2 123" error 2
check "both queries failing is not a pass" error error 2
check "two empty manifests are not a pass" empty empty 2
[[ "$failed" == 0 ]] && echo "restore-drill-test: all passed"
exit "$failed"
