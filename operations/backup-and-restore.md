# Backup and restore

## Backup

```sh
PG_CONTAINER=podman-postgres-1 scripts/backup.sh pas.dump      # container
PGHOST=… PGUSER=pas PGPASSFILE=~/.pgpass scripts/backup.sh pas.dump    # remote (0600 .pgpass; avoid CLI PGPASSWORD)
```

The dump is written to a private temporary file beside the destination and renamed over it only once it is non-empty and `pg_restore --list` can read it, so a failed, empty or interrupted dump leaves the previous backup as it was and the script exits non-zero. Every new dump is mode 0600, whatever the mode of the file it replaces. `scripts/backup-test.sh` (in `just script-tests`) checks this with stand-in commands.

The dump is PostgreSQL custom format. **It contains personal data**; encrypt it at rest and in transit, restrict access, and apply the retention schedule to backups too.

Back up Keycloak's database as well; without it nobody can sign in. The upstream `person-service` and `worker-service` have their own backups, and a PAS restore is only consistent with them if all are restored to a close point in time.

Without `PG_CONTAINER`, the host's `pg_dump` is used: it must be at least the server's major version (19).

## Restore

```sh
createdb pas_new && pg_restore -d pas_new --no-owner --exit-on-error pas.dump
```

Point `DATABASE_URL` at it, then run `pas-migrate up` (a no-op if the dump is current).

## Restore drill

```sh
PG_CONTAINER=podman-postgres-1 scripts/restore-test.sh
```

Backs up the live database, restores it into a throwaway one, compares every table, and drops the scratch database. The comparison is with the backup's own moment: a transaction exports a snapshot, `pg_dump --snapshot` dumps it, and the source's checksums are read from the same snapshot, so writes to the live database during the drill do not fail a good restore. Each table's checksum is its row count and the sum of a hash of each row (constant memory however large the table). It exits 1 when the contents differ, 2 when the drill itself could not run (a query, the dump or the restore failed), and 1 if the dump was not written mode 0600 (`backup.sh` sets `umask 077`: the dump holds personal data). It reports how long the restore took; compare it with your recovery time objective. A database with no public tables is exit 2, not a pass (`scripts/restore-drill-test.sh`, in `just script-tests`, checks this and a failed query on either side with stand-in commands). `RESTORE_DRILL_TAMPER=1` blanks one restored value (the row count stays the same) to prove the comparison notices, and `just restore` requires that run to exit 1; CI runs the drill on seeded rows (`scripts/restore-seed.sql`) both ways. Run it after every schema change and on a schedule. It was run on 2026-10-18 against the development database (30 tables, identical counts); that is evidence the procedure works, not that any production backup exists.

## Keycloak

Keycloak keeps its realm, users, credentials and sessions in its own database (`keycloak` in the development stack). Back it up with the PAS database, from the same schedule:

```sh
PG_CONTAINER=podman-postgres-1 PGDATABASE=keycloak PGUSER=keycloak scripts/backup.sh keycloak.dump
```

To prove a backup brings sign-in back (OPS-8):

```sh
KC_ADMIN_USER=admin KC_ADMIN_PASSWORD_FILE=~/.kc-admin scripts/keycloak-restore-drill.sh    # or: just keycloak-restore-drill
```

It dumps Keycloak's database from `KC_SOURCE_CONTAINER` (only reading from it), restores the dump into a throwaway PostgreSQL, starts a throwaway Keycloak on it with no realm import and no bootstrap administrator, signs in as the backup's administrator through the master realm's `admin-cli` client, and compares the number of users in `KC_REALM` with the source's, read in the same snapshot as the dump. It then removes what it started. Exit 0 is a pass, 1 a restore that does not sign in or has a different number of users, 2 a drill that could not run. It was run on 2026-12-11 against the development stack: realm `pas`, 3 users, the administrator signed in, the restore took 8 s and sign-in worked 27 s after the drill began; with a wrong password it exited 1.

The `ui-e2e` CI job runs the same drill against its disposable `pas-stack-postgres` after the browser stack is ready. On 28 December 2026 the local drill with Keycloak 26.8.4-2 matched the four demo users and signed in after 79 seconds. This measures the demo fixture only. Use deployment backups for the coordinated exercise below.

## A coordinated restore

The PAS refers to people and staff held by `person-service` and `worker-service`, and to accounts held by Keycloak. Restoring one of them to an earlier point than the others leaves references the others cannot answer, so:

1. Restore all four to the same point: the PAS and Keycloak dumps from one schedule, and each upstream service from its own backup taken as close to that time as its procedure allows.
2. Restore Keycloak first: until it is back nobody can sign in, and the PAS cannot check a token.
3. Restore the PAS database, then run `pas-migrate up` before starting the server.
4. Bring `person-service` and `worker-service` back with their own procedures (they are separate systems and not part of this repository).
5. Before reopening to staff: the PAS restore drill and the Keycloak drill above on the restored copies, a sign-in through the UI, and a patient search that reaches `person-service`.
6. Anything done in the PAS after the restore point is gone: tell the clinics, and use the audit log copies (FR-252) to see what was done between the restore point and the failure.

## Not yet decided

Backup frequency, retention, off-site copy, encryption at rest, recovery time and recovery point objectives. These belong to the deploying organisation. The drills give the figures to set them against: how long a restore takes, and that one works. A restore of `person-service` and `worker-service` together with the PAS has not been exercised: they are separate systems.
