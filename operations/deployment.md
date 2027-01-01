# Deployment

## Pieces

| Piece | Image / command | Port | Needs |
|---|---|---|---|
| PostgreSQL 19 | `public.ecr.aws/docker/library/postgres:19@sha256:a3b48114862b375a73475637947e96ac529f8833eb805f85e9b3c7257e5f03e8` (alternative: `podman/postgres/Containerfile`) | 5432 | Persistent volume at `/var/lib/postgresql` |
| Keycloak (or any OIDC provider) | `quay.io/keycloak/keycloak:26.8.4-2@sha256:d6fa62cdbf02f731d58ecc23d26dc90d3696a7bd839d6452189ad19b454bb165` | 8080 | Its own database |
| Valkey 9 (RESP2 session store) | `ghcr.io/valkey-io/valkey:9-alpine@sha256:63acba13b60aa26caba528dd1db935fc635607daf043cd49f76162187059784c` | 6379 | Optional; only for multi-replica UI sessions |
| PAS API | `patient-administration-system-with-rust/Containerfile` (`FROM scratch`, UID `10001:10001`) | 8080 | `DATABASE_URL_FILE` (or `DATABASE_URL`), migrations applied |
| UI | `patient-administration-system-ui-with-svelte/Containerfile` (`FROM scratch`, UID `10001:10001`) | 3000 | `PAS_API_URL`, `PAS_API_TOKEN_FILE`, `OIDC_*` |
| Operator pages (optional) | `cargo run -p patient-administration-system-frontend` | 1241 | `DB_URL` (or `DB_URL_FILE`) |

Development: `podman compose -f podman/compose.yml up -d` (ports overridable with `PAS_PG_PORT`, `PAS_KEYCLOAK_PORT`, `PAS_REDIS_PORT`). Its passwords and the realm's users are **development only**. Never use them in production. See [`governance/container-dependencies.md`](../governance/container-dependencies.md) for the digest-pinned inventory, privilege exceptions, and replaceable registry (`podman/zot/`).

## Order

1. Start PostgreSQL. 2. Apply migrations: `pas-migrate up`. The API image carries it: `podman run --rm -e DATABASE_URL=… --entrypoint pas-migrate <image> up`. It can be run on every upgrade, and `pas-migrate status` shows what is applied. **Stop the server first when `status` lists migration 105 (`stays_in_beds`) as pending**: the release before it writes stays that the new schema refuses. For any other, the old release goes on working, but what it writes after the migration can lack what the new one records, so keep that time short. `down` (one step, or `down N`, or `down all`) and `fresh` lose data: outside development they are refused unless `--database NAME` names the database. 3. Start the API. 4. Start the identity provider and import or create the realm. 5. Start the UI.

## Upgrading PostgreSQL (18 to 19)

A server of one major version cannot read another's data directory: the `postgres:19` image refuses to start on an 18 volume, and changes nothing in it. Move the data with a dump and restore (below) or with `pg_upgrade`. Take a backup first, and use client tools (`pg_dump`, `pg_restore`, `psql`) at least as new as the server: version 18 tools refuse to dump a 19 server. Read the incompatibilities in the [PostgreSQL 19 release notes](https://www.postgresql.org/docs/19/release-19.html); among them, JIT is now off by default, `max_locks_per_transaction` defaults to 128 and RADIUS sign-in is gone.

The development stack, from the repository root, with the same `PAS_*_PORT` variables the running stack was started with. The dump holds every row and the role password hashes: protect it and delete it afterwards.

```sh
# While the old (18) container is still running:
podman compose -f podman/compose.yml stop keycloak          # and stop the API and the UI
podman exec podman-postgres-1 pg_dumpall -U pas --clean --if-exists > pas18.sql
tail -n 3 pas18.sql                                         # must say "cluster dump complete"
podman compose -f podman/compose.yml down                   # keeps the volumes
podman volume export podman_pas_pgdata -o pas18-volume.tar  # a way back
podman volume rm podman_pas_pgdata
# With the compose file that names postgres:19:
podman compose -f podman/compose.yml up -d postgres
podman exec -i podman-postgres-1 psql -U pas -d postgres -q < pas18.sql
podman compose -f podman/compose.yml up -d
```

The restore reports `current user cannot be dropped` and `role "pas" already exists`; both are expected, and any other error is not. These steps were rehearsed on 2026-12-05 on a separate copy of the stack: the rows and the Keycloak realms came over, and Keycloak started on 19.

## Configuration that matters

| Variable | Where | Effect |
|---|---|---|
| `DATABASE_URL`, `DATABASE_URL_FILE` | API, migrations, seed | Connection string, or a mounted secret file path (preferred in containers; fails closed if unreadable or empty) |
| `APP_ENV` | API | `development`, `test` or `production`; any other name is treated as production, and a release build with none set is production. It decides how strict the start-up checks are, whether `pas-seed` runs, and whether `pas-migrate down` and `fresh` need the database named |
| `SERVER_HOST`, `SERVER_PORT` | API | The address and port the API listens on (default `0.0.0.0` and `8080`) |
| `CORS_ORIGINS` | API | The web origins, comma-separated, whose pages may call the API from a browser. **Unset, any origin may**, and the server warns of it at start-up; the UI calls the API from its server and needs none. An entry that is not an origin stops the server |
| `RUST_LOG` | API | What is logged, as `tracing` filters (default `info`). One that cannot be read stops the server at start |
| `OTLP_ENDPOINT`, `OTEL_SERVICE_NAME` | API | Where traces are sent (OTLP over HTTP, for example `http://otel-collector:4318/v1/traces`), and the name they are sent under. Unset, none leave the server |
| `DB_URL`, `DB_URL_FILE` | Operator pages | Connection string for `patient-administration-system-frontend` |
| `DB_MAX_CONNECTIONS`, `DB_CONNECT_TIMEOUT`, `DB_IDLE_TIMEOUT` | Operator pages | The database pool: its size, and in milliseconds how long to wait for a connection (10,000 in production) and how long an unused one is kept (30,000) |
| `HTTP_COMPRESSION`, `HTTP_CONTENT_SECURITY_POLICY` | Operator pages | Whether answers are compressed (default `true`), and a policy to send in place of the one in `src/app.rs` |
| `PAS_COOKIE_SECURE` | Operator pages | Whether the form-protection cookie is sent over HTTPS only. Unset, it is in production and not in development. Do not turn it off in production |
| `PORT`, `BINDING` | Operator pages | The port (default `1241`) and the address (default `localhost`, and `0.0.0.0` in production) |
| `PAS_DASHBOARD_USER_HEADER` | Operator pages | The header in which the sign-in proxy names the person, for example `X-Forwarded-User`. The audit log then says who looked at a patient on these pages; without it, that nobody was named. Set, a page asked for without the header is refused. **The proxy must remove what a browser sends in it** |
| `PAS_API_URL`, `PAS_API_TOKEN` / `PAS_API_TOKEN_FILE` | Operator pages | Where the pages reach the API and the token they send. They need it to read as well: a page that shows a person is not shown when the API cannot record it. The token must be able to write |
| `PAS_DASHBOARD_BEHIND_SIGN_IN` | Operator pages | The operator pages have no sign-in of their own. In production they refuse to start on an address other than loopback (`BINDING=127.0.0.1`) unless this is `true`, which says that a sign-in proxy, or a network only operators reach, stands in front of them (DASH-1). Their forms admit, book and write letters |
| `PAS_PASETO_KEYS_URL` / `PAS_PASETO_KEYS_JSON`, `PAS_PASETO_ISSUER`, `PAS_PASETO_AUDIENCE` | API | Per-user authentication: PASETO v4.public keys (JWKS-style), expected issuer and audience. Keys re-fetched every `PAS_PASETO_KEYS_REFRESH_SECS` (default 300) |
| `PAS_CARRIER_SECRETS`, `PAS_CARRIER_SECRETS_FILE` | API | One signing secret per message carrier: `twilio=<16+ chars>,whatsapp=<old>|<new>`. A carrier signs `timestamp.body` with HMAC-SHA256 (`X-Carrier-Id`, `X-Carrier-Timestamp`, `X-Carrier-Signature: sha256=<hex>`); it can reach `/api/write-back/*` only. To rotate, list both secrets with `|`, move the carrier over, then drop the old one |
| `PAS_REMINDER_LADDER` | API | `true` runs the reminder ladder (CAP-13) instead of the single reminder. `PAS_REMINDER_STEPS` (default `main=7d,second=4d,call=3d,final=24h`), `PAS_REMINDER_MAX_TOUCHES` (default 4), `PAS_LINK_BASE_URL` (the UI's public address; links are `<base>/r/<token>`) |
| `PAS_REQUIRED_LOCALES` | API | Languages every active template must have, default `en-001,cy-001`. Create variants together with `POST /api/letter-template-groups` |
| `PAS_QUIET_HOURS` | API | Window when text-style reminders wait (clinic time), default `21:00-08:00`; `off` disables. See `governance/messaging-rules.md` |
| `PAS_NON_WORKING_DAYS`, `PAS_HOLIDAYS` | API | The working-day calendar (TSC-3) for due dates counted in working days: the days of the week off as three-letter names, default `sat,sun` (`none` for every day worked), and the public holidays as ISO dates, comma-separated (`2026-12-25,2026-12-28`), default none. The PAS names no holiday itself: list the ones your nation or region keeps. A bad value is refused at start-up |
| `PAS_TIMEZONE` | API | **Set this in every deployment: there is no default (NFR-41).** The clinic's IANA time zone. Unset, a write that carries a time is refused (`422`, `code: time_zone_required`; an HL7 v2 message gets `AE` and should be sent again), no reminder or offer is sent, and reads that need a clock fail. A name that is not recognised stops the server at start, naming it |
| `PAS_HELP_LINE` | API | An optional sentence appended to reply texts where a person can help ("Call 01234 567890.") |
| `PAS_TIMEZONE` | UI | The same zone; set it to the API's value. Unset, the pages that show or take times are refused with a message. A name that is not recognised is an error that names it |
| `PAS_TIMEZONE` | Operator pages | The same zone. Unset, the pages show times in UTC and say "UTC" beside them. A name that is not recognised stops the server at start, naming it |
| `PAS_SUSPICION_PROFILE` | API | Which suspected conditions are tracked, with each one's subtypes, target, cancel rule and booking priority (spec 20): `generic` (the default: no national lists, no targets), `wales` (the Suspected Cancer Pathway: cancer sites and 62 days), or the path of your own `.json` profile. Checked at start-up; a bad one stops the server. Changing it later does not rewrite suspicions already recorded |
| `PAS_REQUIRE_AUTH` | API | `true` refuses to start without per-user auth. Set it in every real deployment |
| `PERSON_SERVICE_URL`, `WORKER_SERVICE_URL` | API | Where the identity services are. Unset, letters, patient search and HL7 ADT fail |
| `PERSON_SERVICE_TOKEN`, `PERSON_SERVICE_TOKEN_FILE`, `WORKER_SERVICE_TOKEN`, `WORKER_SERVICE_TOKEN_FILE` | API | The bearer token sent to each identity service (or mounted secret file). Unset, requests go without one, so set both wherever the service checks its callers |
| `UPSTREAM_TIMEOUT_SECS` | API | How many seconds to wait for an identity service (default 10, 1 to 600) |
| `PERSON_SERVICE_WEBHOOK_SECRET`, `PERSON_SERVICE_WEBHOOK_SECRET_FILE`, `WORKER_SERVICE_WEBHOOK_SECRET`, `WORKER_SERVICE_WEBHOOK_SECRET_FILE` | API | **Set both wherever the identity services merge records.** The secret each one signs its merge notices with (`POST /api/upstream/person-merged` and `/worker-merged`), or a mounted secret file. Unset, every notice is refused, and a merged patient's bookings stay under the retired id |
| `PAS_REQUIRE_UPSTREAMS` | API | `true` refuses to start without both URLs. It does not check that they answer, so an outage cannot stop a replica restarting; `/api/health` reports that. Set it in every real deployment |
| `PAS_ALLOW_LEGACY_API_TOKEN` | API | `true` keeps the shared token working alongside per-user tokens (migration only) |
| `API_TOKEN`, `API_TOKEN_FILE` | API | Shared bearer token (or mounted secret file), used when per-user auth is off. **Unset with no keys means trusted-caller mode** |
| `PAS_API_URL`, `PAS_API_TOKEN` / `PAS_API_TOKEN_FILE` | UI | Where the UI reaches the API, and the token it sends (the file form is re-read, for a rotating service token) |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET`, `OIDC_CLIENT_SECRET_FILE` | UI | Sign-in (prefer `OIDC_CLIENT_SECRET_FILE` in containers) |
| `OIDC_SESSION_HOURS`, `OIDC_IDLE_MINUTES` | UI | Session limits (8 h, 30 min; `0` idle minutes is no idle limit). Anything that is not a number stops the UI server at start, naming the setting |
| `OIDC_SCOPES` | UI | The scopes asked for at sign-in (default `openid profile email`) |
| `OIDC_TENANT_ID` | UI | Accept only people of this Microsoft Entra tenant: an identity token whose `tid` claim is another, or absent, is refused |
| `OIDC_IDP_HINT` | UI | Sent to the provider as `kc_idp_hint`, so that Keycloak goes straight to that identity provider (for example `entra`) instead of showing its own choice |
| `OIDC_REDIRECT_URI` | UI | The address the provider sends people back to, when it is not the one the browser used with `/signin/oidc/callback` |
| `OIDC_END_SESSION=true` | UI | Signing out also ends the provider's own session |
| `HOST`, `PORT` | UI | The address and port the UI server listens on (default `0.0.0.0` and `3000`) |
| `UI_PROTOCOL` | UI | The protocol of a request that arrives with no `X-Forwarded-Proto` (default `http`). Behind a proxy that ends TLS, have the proxy send the header instead |
| `OIDC_SESSION_STORE=redis`, `REDIS_URL`, `REDIS_URL_FILE` | UI | Needed with more than one UI replica (prefer `REDIS_URL_FILE` when the URL includes credentials) |
| `PAS_PORTAL_URL` | API | Public address, exposed to templates as `portal_url` |
| `PAS_REMINDERS_ENABLED`, `PAS_REMINDER_LEAD_HOURS` | API | Switch reminders on; lead time (default 24 h) |
| `PAS_EMAIL_PROVIDER`, `PAS_WHATSAPP_PROVIDER`, `PAS_APPLE_MESSAGES_PROVIDER`, `PAS_SMS_PROVIDER` | API | `log`, or `none` or unset for off. Any other name stops the server at start. **No real carrier exists yet** |
| `PAS_DEFAULT_COUNTRY_CODE` | API | Country code, 1 to 3 digits with no `+` (for example `44`; anything else stops the server at start), that lets a national mobile number (`07700 …`) be accepted and stored as E.164. Unset: only `+…` numbers are accepted, and a STOP is matched on the ending of a number the record holds in national form |
| `PAS_REBOOK_HORIZON_DAYS`, `PAS_REBOOK_MIN_NOTICE_HOURS`, `PAS_REBOOK_OFFER_MINUTES` | API | Rebook options (CAP-5): how far ahead alternatives are looked for (default 42 days), the least notice a slot offered may have (24 hours), and how long the patient has to choose (120 minutes) |
| `PAS_TRANSPORT_PROVIDER` | API | Unset or `none` (the default): **no transport provider**, so no ride is booked. An eligible, consenting patient's confirmed appointment records `no_provider`, staff see it on their home page and at `GET /api/transport/not-booked`, and arrange the ride by hand; start-up logs a warning saying so. `demo` installs a client that makes rides up and shows them as booked: for demonstrations only, never with patients (PA-01). **No real provider exists yet** |
| `PAS_CLINIC_ADDRESS` | API | Destination sent to the transport provider (CAP-15). Default `the clinic`, which no real provider can use: set it before transport is switched on |
| `PAS_EXPORT_KEY`, `PAS_EXPORT_KEY_FILE` | API | 32 random bytes, base64-encoded (or mounted secret file), that seal bulk export files at rest and make the patient pseudonyms in them (OEMR-7). Every replica must have the same one. Unset, `GET /fhir/$export` answers `503` and nothing is exported. Changing it makes files already built unreadable and changes every pseudonym, so a warehouse can no longer link old and new exports |
| `PAS_EXPORT_HOURS` | API | How long a finished bulk export's files are kept before they are deleted, default 24, 1 to 168 |
| `PAS_FOLLOW_UP_HOURS` | API | When a follow-up task after a miss on a listed service is due (CAP-7), default 48 |
| `PAS_RTT_BREACH_WEEKS` | API | The wait target, in weeks, that a new RTT pathway is given (default 18, the United Kingdom's; 1 to 520). Set it to your own country's or service's target. A pathway keeps the target it started with, so a change applies only to clocks started afterwards (FR-255) |
| `PAS_CHECK_WEEKS`, `PAS_CHECK_REPEAT_DAYS` | API | The long-wait "still needed?" list (CAP-8): pathways waiting at least this many weeks (default 26) with no check in this many days (90) |
| `PAS_ANALYTICS_K` | API | Smallest cell the analytics feeds show (default 10; never below 5, whatever is set) |
| `PAS_TRIAGE_TARGETS` | API | JSON of triage category to minutes to first clinician contact, for example `{"very_urgent": 15}`; categories left out keep 0, 10, 60, 120 and 240 (`immediate`, `very_urgent`, `urgent`, `standard`, `non_urgent`); an invalid value stops start-up |
| `PAS_FHIR_BASE_URL` | API | The address of the R4 endpoint (`https://host/fhir/r4`, no trailing slash) used for `fullUrl` and `self` links in IHE Scheduling Bundles. Unset: built from the request's `Host` and `X-Forwarded-Proto`, which the caller writes, so **set it in every deployment**; the server warns at start-up when it is unset outside development, and a `Host` that is more than a name and a port is replaced by `localhost` (NFR-45) |
| `PAS_FHIR_R5_BASE_URL` | API | The address of the R5 endpoint (`https://host/fhir`, no trailing slash) used for `fullUrl` and `self` links in R5 search Bundles (Flag, Observation). It is also the base of a bulk export's status and file addresses, where the caller sends its access token. Unset, it is built from the request's `Host` and `X-Forwarded-Proto`: **set it in every deployment**, for the same reason as `PAS_FHIR_BASE_URL` (NFR-45). |
| `PAS_DB_MAX_CONNECTIONS` | API | The most database connections one server holds (default 10, 1 to 1000). The ceiling on bookings at once: raise it when `pas-load` shows bookings levelling off while the database has room (`operations/load-testing.md`); replicas times this must stay under PostgreSQL's `max_connections` |
| `PAS_HOLD_MINUTES` | API | How long an IHE `$hold` keeps a proposed appointment from being booked by anyone else (default 10, 1 to 1440) |
| `PAS_SUB_SECRET_<NAME>` | API | The signing secret for an event subscription that names it (`secret_env`, for example `PAS_SUB_SECRET_PARTNER`). Each notification carries `X-PAS-Signature-V1: t=<unix seconds>,v1=<hex>`, the HMAC-SHA256 of the timestamp, a dot and the body, which receivers verify and refuse when the time is more than five minutes from theirs. A subscription naming a variable that is not set is not sent to |
| `PAS_NOSHOW_SHADOW_MIN_DAYS` | API | Days of shadow data a clinic needs before the no-show score may go live there (default 28) |
| `PAS_TOLERANCE_CHECK_MINUTES` | API | How often tolerances are checked for red (default 60; `0` turns the timer off) |
| `PAS_OUTBOX_MAX_RETRIES` | API | Attempts before an outbox event is dead-lettered (default 10). Only a delivery that may pass later uses them: one the receiver refuses outright (a 400 or 422, an HL7 `AR`) is dead-lettered at once, and a deferred one waits 5 s, doubling to 15 minutes, or the receiver's `Retry-After` (NFR-32). A dead letter holds the later events of its record until it is replayed or skipped (`POST /api/admin/outbox/dead-letters/{id}/skip`) |
| `PAS_OUTBOX_STALE_SECONDS` | API | `GET /api/health` says `degraded` when the oldest undelivered event is older than this (default 1800, 60 to 604800), on a server that runs the outbox dispatcher; it also says so when the dispatcher has not finished a tick for three intervals (NFR-34) |
| `PAS_HL7_DEDUPE_DAYS` | API | How long a received HL7 v2 message is remembered, so a resend with the same MSH-10 is answered from its first ACK and not processed again (default 7, 1 to 3650; NFR-31). Only a hash of MSH-10 is kept |
| `PAS_HL7_TLS_CERT_FILE`, `PAS_HL7_TLS_KEY_FILE` | API | PEM certificate chain and private key for the MLLP listener (`HL7V2_MLLP_BIND`). Set both for TLS; one without the other stops the server at start. Without them the listener is plain TCP, and starts only on a loopback address (see the next two settings) |
| `PAS_HL7_TLS_CLIENT_CA_FILE` | API | With the two above: the MLLP listener asks each sender for a certificate signed by this CA and refuses one without. MLLP carries no bearer token, so this is the only check of who sends: without it the server does not start with `HL7V2_MLLP_BIND` on an address other than loopback (NFR-53) |
| `PAS_HL7_ALLOW_UNVERIFIED_SENDERS` | API | `true` starts the MLLP listener on any address without asking senders for a certificate, with a warning at each start. Only where a firewall or a tunnel lets known senders alone reach the port: whoever reaches it can admit, discharge and merge patients (default `false`) |
| `PAS_HL7_IDLE_SECONDS` | API | An MLLP connection with no frame for this long is closed (default 30, 1 to 86400) |
| `PAS_HL7_MAX_CONNECTIONS` | API | MLLP connections open at once; one more is closed at once (default 64, 1 to 10000) |
| `PAS_LOOP_LIMIT`, `PAS_LOOP_WINDOW_SECONDS` | API | A write (POST, PUT, PATCH, DELETE) that succeeds and repeats exactly, from the same caller to the same path with the same body, more than `PAS_LOOP_LIMIT` times (default 10) in `PAS_LOOP_WINDOW_SECONDS` (default 60) is refused with `429`, `code: repeated_change` and `Retry-After`, and logged once (`pas::loop_guard`), so a write-back loop with a subscriber is seen (TSC-12). `0` turns it off. Counted in each process, so with several replicas a loop is caught at the limit on each |
| `PAS_WEBHOOK_URL`, `PAS_WEBHOOK_SECRET`, `PAS_WEBHOOK_SECRET_FILE`, `PAS_WEBHOOK_TIMEOUT_SECS` | API | Where domain events are posted; with a secret (or mounted secret file) each post carries `X-PAS-Signature-V1: t=<unix seconds>,v1=<hex>` (HMAC-SHA256 of the timestamp, a dot and the body), which receivers must verify in constant time, refusing a timestamp more than five minutes from their clock and an `X-PAS-Event-Id` already seen (TSC-13); timeout default 10 seconds. Each event is posted once per delivery attempt, from the outbox, with the outbox row's id in `X-PAS-Event-Id` (a retry repeats that id). With neither this nor `HL7V2_OUTBOUND_PEER` set, the server warns at start and outbox events are marked published and sent nowhere (subscriptions still get theirs) |
| `PAS_CURSOR_KEY`, `PAS_CURSOR_KEY_FILE` | API | The secret (or mounted secret file), at least 32 bytes, that signs the cursor to a list's next page. Every replica must have the same one, and changing it makes every cursor already handed out fail with a `422` (the UI then goes back to the first page). Unset, each process makes its own, so a next page fails after a restart or on another replica; the server warns of this outside development. Shorter than 32 bytes stops start-up |
| `PAS_RATE_LIMIT_RPM` | API | Requests per client IP address in each fixed minute (default 600; `0` turns it off). A client can send up to twice that across the end of a minute. Behind a proxy every request may share one address: check before going live. `PAS_RATE_LIMIT_BURST` is no longer read, and the server warns if it is set |
| `LOCKOUT_CLIENT_ADDRESS_AFTER_COUNT` | API | `401`s from one client IP address in 15 minutes before it is refused (`429`) until they end (default `0`, off). The SvelteKit UI and the operator front-end call the API for all their users from their own address, so with them in front a lockout refuses every user once some have sent expired tokens: turn it on only where callers reach the API directly. Behind a proxy it likewise locks every client out together. Its old name, `PAS_AUTH_LOCKOUT_FAILURES`, is read only when this is not set, and the server warns at start-up while it is set |
| `PAS_BED_HOLD_MINUTES` | API | How long a pre-admission holds a bed, 1 to 10080 minutes (OFH-4). `0` or unset (the default) means a hold never lapses, as before. A `hold_minutes` on the pre-admit request overrides it. A job runs every minute and gives back a bed whose hold has lapsed, cancelling the planned encounter |

## TLS

Terminate TLS in front of the UI and send `X-Forwarded-Proto: https` (see `container-server.mjs`); the UI then sets HSTS. Without it the UI treats requests as plain HTTP, and sign-in redirects use `http://`.

### Post-quantum key exchange

Recorded traffic can be read later by a large enough quantum computer, so key exchange comes first ([guidance](../spec/post-quantum-cryptography/index.md), [inventory](../governance/cryptography-inventory.md)). The hybrid group is `X25519MLKEM768`, TLS 1.3 only. **Each hop is a separate connection, and a hop without it still connects**, so check each one. This does not make a deployment quantum-safe.

- **Proxy.** Use one that offers `X25519MLKEM768` (for example one built on OpenSSL 3.5 or later) with TLS 1.3, on the browser side and on every side behind it. Do not pin a curve list; where one is required, put the hybrid first and keep `X25519`.
- **PostgreSQL 18 and 19** do not offer the hybrid by default. With OpenSSL 3.5 or later on the server, set `ssl_groups = 'X25519MLKEM768:X25519:prime256v1'` in `postgresql.conf` and reload. The server's, front-end's and migrator's own connections then use it, as do clients on OpenSSL 3.5 such as `psql` and `pg_dump`. Ask for TLS in the database URL (`sslmode=require` or stricter).
- **The API, front-end and UI server** offer it with no setting. The MLLP listener uses it when a sender offers it; `pas_hl7_tls_handshakes_total{group="..."}` on `/api/admin/metrics` shows what senders actually negotiate. Do not refuse classical senders before their owners have agreed a date.
- **Backups.** The dump is not encrypted by the project. If you encrypt it, or a key that protects it, with RSA or elliptic curves alone, it has the same risk as recorded traffic (PQC-3).

Check any TLS server with OpenSSL 3.5 or later (the handshake fails if it has no hybrid):

```sh
openssl s_client -connect host.example:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -i group
# PostgreSQL: add -starttls postgres and use port 5432
```

`scripts/check-pg-tls-groups.sh` shows the PostgreSQL behaviour above on a throwaway container.

## Backfill offers

`PAS_BACKFILL_OFFERS=true` makes the server offer a released slot to the next patient on the standby list, in order of time on standby and nothing else. Each offer lasts `PAS_OFFER_MINUTES` (default 30, never past the slot's start); a scan every minute expires offers that ran out and offers the slot to the next patient. The message carries a single-use link to `{PAS_LINK_BASE_URL}/o/{token}`; opt-outs apply as for every message, and a patient who cannot be messaged simply has their offer run out. No offer is made in quiet hours, while messages are paused or with no carrier, and the server does not start with offers on and `PAS_LINK_BASE_URL` unset (FR-298). Leave it off until real message delivery (NOT-3) and the wording have been reviewed.

## Image provenance

Each release is for `linux/amd64` and `linux/arm64`. The tag `vX.Y.Z` of each image serves both, so `podman pull` picks the one for the machine; `vX.Y.Z-amd64` and `vX.Y.Z-arm64` name one each. The release page carries a signed archive, SBOM and provenance per image and architecture, named `pas-server-<arch>-X.Y.Z.*` and `pas-ui-<arch>-X.Y.Z.*`.

Both images carry the standard OCI labels `org.opencontainers.image.version`, `.revision`, `.source`, `.licenses` and `.title`. The release workflow (`.github/workflows/release.yml`) fills them from build arguments: `VERSION` is the tag without its `v`, which `scripts/release-notes.sh` has already checked against the server crate's version and the changelog; `REVISION` is the commit; `SOURCE` is the repository. After pushing, the workflow pulls each image and fails the release if its `version` label is not that version. A local build without the arguments is labelled `unknown`, never a guess:

Before anything is built for publication, the release workflow's `gate` job requires the `ci-ok` check of `.github/workflows/ci.yml` to have passed for the tagged commit itself (`scripts/release-gate.py`; it waits up to an hour while CI is still running). Push the commit to `main`, let CI finish green, then tag it. A refused gate names the reason (`no ci-ok check run`, `concluded failure`, still `queued` at the deadline) and nothing reaches the registry.

    podman build --format oci -f patient-administration-system-with-rust/Containerfile --build-arg VERSION=0.45.0 --build-arg REVISION=$(git rev-parse HEAD) -t pas-server .
    podman inspect pas-server --format '{{ index .Config.Labels "org.opencontainers.image.version" }}'

Both `FROM scratch` images omit shells and `curl`, so each has its own probe. For the API there are three, because a restart cures only one kind of fault (FND-218, NFR-54):

| Command | Succeeds when | Use it for |
|---|---|---|
| `pas --healthcheck live` | The process answers HTTP, whatever the answer | Liveness: restart the container when it fails |
| `pas --healthcheck` | `/api/health` says the database is `ok` | Readiness: send no requests while it fails |
| `pas --healthcheck strict` | `/api/health` says `status: ok`: the database, both neighbouring services, the outbox, the HL7 listener and the jobs | A check after a deployment. Never a probe: a neighbour that is down would take every replica out together |

For the UI use `node /app/container-server.mjs --healthcheck`. Verify and publish portable `.oci.tar` releases with `scripts/scan-container.sh` and `scripts/container-release.py` (see [`governance/container-dependencies.md`](../governance/container-dependencies.md)).

## Applying a change to the development realm

Keycloak imports `podman/keycloak/pas-realm.json` only when the realm does not exist. To apply an edit to a running development stack, delete the realm and create it again from the file:

    TOKEN=$(curl -s -d client_id=admin-cli -d username=admin -d password=admin -d grant_type=password \
      http://localhost:8190/realms/master/protocol/openid-connect/token | jq -r .access_token)
    curl -X DELETE -H "Authorization: Bearer $TOKEN" http://localhost:8190/admin/realms/pas
    curl -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
      --data @podman/keycloak/pas-realm.json http://localhost:8190/admin/realms

Staff and administrators need a one-time code at sign-in (`governance/mfa-plan.md`).

## Before real patients

Read the [path to production](../governance/path-to-production.md): what production means here, and how far each item it needs has got. The largest gaps need people rather than code: a Clinical Safety Officer, DPIA sign-off, an external penetration test, real carriers, and review of the translations.

## Issuing API tokens (per-user authentication, DTAC-4)

The API verifies PASETO v4.public tokens; something must issue them. This repository ships a small issuer, `pas-token-issuer` (in the API image as `/usr/local/bin/pas-token-issuer`), for **services**: the UI's server and operator tooling. Staff and patients still sign in through Keycloak; the UI's server then acts for them, and the API records `svc:<service> for <person>`.

```sh
pas-token-issuer keygen --dir /secrets/pas-issuer --kid 2026-10        # once; private.key is 0600
pas-token-issuer serve  --key /secrets/pas-issuer/private.key --kid 2026-10 --sub pas-ui \
  --ttl 300 --token-file /run/pas/service.token --bind 0.0.0.0:8195     # keys at /keys.json
```

Point the API at `http://<issuer>:8195/keys.json` (`PAS_PASETO_KEYS_URL`), set `PAS_REQUIRE_AUTH=true`, and point the UI at the token file (`PAS_API_TOKEN_FILE`). Tokens last five minutes and the file is rewritten every half-TTL.

- **The private key is the crown jewel.** Keep it in your secret store, readable by the issuer only. Anyone with it can act as any user the API knows.
- **The keys URL must be `https`** outside loopback; the API refuses plain `http` otherwise.
- **Rotation:** generate a new key under a new `kid`, publish both public keys (merge the two `keys.json` documents) until the longest token has expired, switch the issuer to the new key, then drop the old one. The API re-reads the keys every `PAS_PASETO_KEYS_REFRESH_SECS`.
- **Per-person tokens** at the API (rather than the UI acting for people) need a full authentication service in place of this issuer. The API does not change: it only reads the key set.
- **Development:** `sh scripts/dev-auth.sh` does all of the above with a throwaway key.
- **One token per integration (TSC-5).** Give each integration its own token limited to its job, so a leaked one can do nothing else: `--attr svc=true --attr integration=audit-export` (`--attr` replaces the default `svc=true`, so name it again). The integrations are `hl7v2`, `fhir-read`, `fhir-bulk`, `reporting`, `changes` and `audit-export` (spec/09); repeat `--attr integration=…` for more than one. A name the API does not know reaches nothing. The UI's own token stays unlimited: it acts for every role.

## Voice keypad and WhatsApp (CAP-13)

- Voice: the carrier calls `POST /api/write-back/ivr/menu` when a call connects and `/press` for each key, signed like the other carrier endpoints. The PAS does not place calls or speak.
- WhatsApp: set `PAS_WHATSAPP_REQUIRE_OPTIN=true` **before** any WhatsApp carrier goes live. Record opt-ins (`PUT /api/patients/{id}/whatsapp-optin`) and provider approvals (`PUT /api/letter-templates/{id}/whatsapp-approval`) first.

## Release trust and offline verification

Provision `PAS_RELEASE_SIGNING_KEY` as an Ed25519 private key secret. A separate administrator supplies the trusted OpenSSH allowed-signers entries in `PAS_RELEASE_ALLOWED_SIGNERS` (a repository variable) for `PAS_RELEASE_SIGNER_PRINCIPAL`, default `release@patient-administration-system.invalid`. Maintain an independent copy for recipients. Keep prior trusted keys while their releases remain deployed. A push with either input missing or mismatched stops before login. Manual rehearsals use temporary keys. Weekly scans use the latest release's signed OCI archives and the independently maintained list.

The CI independence drill builds on one runner, signs the verification files on another and sends its public key through a job output. A fresh runner verifies the archives, including PostgreSQL, and tests the loaded image IDs with pulls disabled. `just container-independence` runs the build stage locally. The cross-runner checks require the signing and restore jobs.
