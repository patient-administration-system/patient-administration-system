# Tutorial: a first appointment

After [`INSTALL.md`](../../INSTALL.md) the system runs, and every list is empty: the PAS holds no people, because patients and staff live in two other services. This tutorial puts one appointment in, so that you can see it as the patient, as staff, and in the audit trail. It takes about five minutes once the stack is up.

**Development only.** It uses the published development passwords and made-up ids. Do not use real patient data.

## Before you start

- The steps of [`INSTALL.md`](../../INSTALL.md) are done: PostgreSQL and Keycloak are up, the schema is migrated, and the API and the UI are running.
- `jq` is installed (`jq --version`).
- You are in the repository root.

If you chose other ports, use them below: the API is `BASE` (default `http://localhost:8080`) and Keycloak is `KEYCLOAK_URL` (`http://localhost:8180` with the default compose ports).

## 1. Book the appointment

```sh
KEYCLOAK_URL=http://localhost:8180 patient-administration-system-with-rust/demo-appointment.sh
```

The script prints each call it makes. In order, it:

1. creates a schedule and one free 20-minute slot a week from today, with a FHIR R5 transaction Bundle (`POST /fhir`);
2. books that slot for the development patient (`POST /api/slots/{id}/book`). The patient is only an id, the one the development Keycloak realm gives its `patient` user;
3. reads the patient's appointments and the appointment's history back;
4. records an identity check for the `patient` sign-in account (`PUT /api/identity-proofings/{subject}`). The portal shows a person their record only after a member of staff has recorded that the account belongs to that patient; the script does it as staff would, and needs `KEYCLOAK_URL` to look the account up.

Run it again and it finds the appointment it made and books nothing new.

If the API was started with `PAS_REQUIRE_AUTH=true`, keep `sh scripts/dev-auth.sh` running: the script sends the token that keeps fresh in `.dev-auth/service.token`.

## 2. See it as the patient

Open <http://localhost:5173>, choose **Sign in**, and sign in as `patient` with the password `patient`. **My appointments** shows the booking on the calendar and under "Coming up", with its date, time and the status **Booked**. The page says which clock the times are on (`PAS_TIMEZONE`).

Before step 1 the same page answers "Your account has not been checked by our staff yet". That is the identity check doing its job, not a fault.

## 3. See it as staff

Sign out, then sign in as `admin` with the password `admin`. Staff are asked for a one-time code: add the development key `JBSWY3DPEHPK3PXP` to an authenticator app and enter the code it shows. **Appointments** shows the booking on the calendar, and **Schedule** shows it in the four-week grid.

## 4. Read what was recorded

Every change writes an audit row in the same transaction. Take the appointment id the script printed:

```sh
curl -s http://localhost:8080/api/appointments/<id>/history | jq '.data'
curl -s 'http://localhost:8080/api/audit/entity?entity_type=appointment&entity_id=<id>' | jq '.data | map({action, user_id, at})'
```

With `PAS_REQUIRE_AUTH=true`, add `-H "authorization: Bearer $(cat .dev-auth/service.token)"`.

The whole API is described at <http://localhost:8080/swagger-ui/>.

## 5. Beds as well

```sh
cargo run -p patient-administration-system --bin pas-seed          # one facility, ward, room and three beds
patient-administration-system-with-rust/demo.sh                    # admit, transfer, discharge, audit
```

## What you did not see, and why

- **Names.** A patient is an id until `person-service` is connected (`PERSON_SERVICE_URL`); staff likewise with `worker-service`. Patient search answers `503` without them.
- **Reminders.** They are off by default (`PAS_REMINDERS_ENABLED`), need a contact point from `person-service`, and no carrier is integrated: the senders only log. Nothing leaves the system.
- **A real identity check.** The script records one for a made-up person. In a deployment a named member of staff does it, or a digital identity scheme (open question 2 in [`spec/16-open-questions.md`](../../spec/16-open-questions.md)).

## Clean up

Stop the API and the UI with `Ctrl` and `C`. `podman compose -f podman/compose.yml down` stops the services and keeps the data; add `-v` to delete it.

## How this page was checked

By hand on 2026-12-10, on a freshly migrated PostgreSQL 19 with the repository's Keycloak realm: both scripts against the API in trusted-caller mode and with `PAS_REQUIRE_AUTH=true`, then the patient and staff pages in Chromium. Since then CI runs both scripts on every push (`scripts/demo-test.sh`, at the end of the browser-test job), in trusted-caller mode and with the realm; the pages in the browser are not part of that run. If a step fails for you, the page is wrong: please [open an issue](https://github.com/patient-administration-system/patient-administration-system/issues).

## Next

- How a change is made: [`CONTRIBUTING.md`](../../CONTRIBUTING.md).
- Why it is built this way: [decision records](../decisions/index.md).
- What it must do: [`spec/index.md`](../../spec/index.md). What is left before real use: [path to production](../../governance/path-to-production.md).
