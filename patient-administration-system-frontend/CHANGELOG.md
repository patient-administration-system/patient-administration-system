# Changelog

All notable changes to `patient-administration-system-frontend` are documented in this file. Format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); this
crate follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- The patient pages read the answers of the current person-service, and those of older releases, and its name for the type of an identifier (FND-144).

### Added

- The patient page shows middle names and the name the person goes by, and every list, picker and board shows that name after the whole one (FR-283). A name held as one text is shown; it was blank.
- The admission form has a time, on the clinic's clock (`PAS_TIMEZONE`), for an admission entered late; empty is now. The page then says when the patient was admitted, and names the clock (FR-282, FND-131).
- Each page that shows a person records who looked in the PAS's audit log, and shows nobody when that fails (FR-277, FND-94). `PAS_DASHBOARD_USER_HEADER` says which header the sign-in proxy names the person in. **Deploy changes first:** the pages now need the PAS API for reading too, with a token that may write.

### Fixed

- When the PAS does not answer a form in time, the page says that it does not know whether it was done, and asking again does it once (FR-277, FND-96). It said "could not be reached", and pressing again could book twice.
- The patient page shows as MRN only a number that its record says is the hospital's, names every other number by its kind, and shows no number or address marked old or out of its period (FR-277, FND-98).
- The booking form offers and confirms slots on the clinic's clock (`PAS_TIMEZONE`) and names it, as do the audit panel and the footer (FR-275, FND-92). They were in UTC, and only the footer said so. **Set `PAS_TIMEZONE` to the API's value.** A name that is not a time zone stops the server at start.
- When person-service does not answer, the patient list and the three forms say that the list cannot be read (FR-275, FND-93). They said "No patients yet" and invited staff to register someone.
- A list that stops short says so (FR-256, TST-11): the bed picker, the RTT cockpit, the patient pickers and the patient list. The cockpit shows the true number of pathways, not 500, and no longer says "all within threshold" when it has not shown them all.
- The RTT cockpit flags a breach as soon as the clock passes the target, not a week later, and keeps the earlier start when one is repeated, as the PAS does (FR-253).

### Security

- In production, `start` refuses an address other than loopback unless `PAS_DASHBOARD_BEHIND_SIGN_IN=true` (DASH-1): these pages have no sign-in, and their forms admit, book and write letters.

### Changed

- axa 0.14 to 0.15, and `axa-test` 0.6 (AXA-12). No code change: what 0.15 adds (unique and cron jobs in the job queues, `axa::mail`, `axa::storage`) is not used here, and nothing here runs a job queue on `connect_existing`, the one case that needs a setup migration first.
- axa 0.13 to 0.14, and `axa-test` 0.5 (AXA-11). No code change and nothing changes with none: this front-end builds no `config::Http` by hand and uses neither axa's outbox, its job queues nor its webhooks, the parts whose tables and types grew a `tenant`. `HTTP_LOG_TENANT` (off by default) would add a `tenant` field to each request's span; nothing here sets a tenant.
- axa 0.12 to 0.13, and `axa-test` 0.4. No code change. With none: the standard stack refuses a browser's cross-site write (`403`, `cross_site_write_refused`, or `origin_mismatch` when an `origin` is not the request's host and there is no `sec-fetch-site`), so a proxy in front must pass the original `Host`; a compressed request body is decoded before the body limit counts it; `DB_URL` may come from `DB_URL_FILE`, and setting both refuses to boot; Postgres connections carry `application_name` (`DB_APPLICATION_NAME` overrides it).
- axa 0.11 to 0.12: renaming only. The feature `sqlx` is `postgres-sqlx` and `axa::sqlx` is `axa::postgres_sqlx`; `axa-test` 0.3.
- axa 0.10 to 0.11. **Deploy changes first:** the service reads `DB_URL`, not `DATABASE_URL`, and production refuses to boot without it; `HTTP_CSP` is `HTTP_CONTENT_SECURITY_POLICY`; `LOCO_ENV` is not read, so set `APP_ENV`. The probes are `/_health/live`, `/_health/ready` and `/_health/startup`, and `/_ping` and `/_readiness` answer `404`. `/_health` is this service's own and is unchanged. With no code change here: a database that cannot serve answers `503` with `Retry-After`, not `500`; every response carries `cross-origin-opener-policy`, `cross-origin-resource-policy` and `permissions-policy`; a response that sets the `pas_csrf` cookie is `no-store` and not compressed; and readiness refuses once shutdown begins. `axa-test` 0.2; the database tests read `DB_URL`, which `just rust-db` passes on from `DATABASE_URL`.
- axa 0.7 to 0.10. The request-level test helpers left axa's `testing` feature for the new `axa-test` crate, a dev-dependency here, and the tests import `axa_test::prelude`. Nothing that 0.8 or 0.9 changed (the outbox, the job queue, idempotency keys, offset paging) is used here.
- Moved to axa 0.7. The ward and patient pages read their id with `axa::extract::Path`, so a malformed id is a `400` problem whose `detail` says what was wrong and quotes nothing sent. The write forms keep Axum's `Form`, which axa does not offer. A client that stops reading a response is dropped after `SEND_STALL_TIMEOUT_SECONDS`, 60 by default, and a `GET` holding a page's `ETag` gets `304`; no page sets one yet. A write breaking a check or not-null constraint answers `422`, not `500`.
- Moved to axa 0.6.1. Every refusal is now an RFC 9457 problem, `application/problem+json` with `type`, `title`, `status`, `code` and, where there is more to say, `detail`, in place of `{error, description}`. An unmatched path and a missing file under `/static` were a bare `404` and are now problems too. An idle connection is kept for `KEEP_ALIVE_TIMEOUT_SECONDS`, 75 by default, and a violated database constraint answers `409`, not `500`. The `problem` feature is no longer named: `axa::problem` is always there.
- The page policy allows only this service: no `'unsafe-inline'` and no unpkg (AXA-2). The styles moved from the layout and 50 `style` attributes into `assets/static/css/app.css`, and HTMX 2.0.3 is served from `/static/js`, with the same integrity hash. HTMX is configured not to add its own styles or evaluate text.
- Calls to the PAS API and `person-service` carry the `X-Request-Id` of the request they serve (AXA-6), so a failing page can be followed across services.
- `GET /_readiness` answers `503` naming `database` while the database cannot be reached (AXA-4). It is axa's route, as is `/_ping`; `/_health` still answers `200`, and says `unreachable`. Point an orchestrator at `/_readiness`.
- The `pas_csrf` cookie carries `Secure` by default everywhere production-like (AXA-5). `PAS_COOKIE_SECURE` overrides it either way, and a value that is neither yes nor no leaves the default.
- Moved from SeaORM to sqlx (SQLX-1): axa's `sqlx` feature, literal SQL in `src/models/`, and `db migrate` and `db status` directly on the pool. Each query asks for the same rows as before, and pages sort as before.
- Read PAS API refusals as RFC 9457 problems with `axa::problem` (FR-206).
- Replaced Loco with [axa](https://crates.io/crates/axa) (FR-205). Every page renders byte for byte as before; the footer now says Axum.
- Moved to axa 0.5. Every response now has a `content-security-policy`, the policy in `src/app.rs`, which allows the pages' inline styles and HTMX from unpkg. `--help` and `--version` describe this service, and `check` prints its settings with no database.
- A release build with no `APP_ENV` is production, a production `DATABASE_URL` must set `sslmode` unless it is loopback or `DB_ALLOW_INSECURE=true`, and a client that does not finish its headers in 30 seconds is dropped (`HEADER_READ_TIMEOUT_SECONDS`). The server speaks HTTP/1 only, holds at most 10,000 connections (`MAX_CONNECTIONS`), and `db reset`, `db down` and `db truncate` are refused by `cli::parse` before the service runs.
- Logs show a route template, or `unmatched`, and not the path. A `404` or `400` no longer logs as an error.
- Configuration comes from the environment and `src/app.rs`. `config/` is gone, and `APP_ENV` replaces `LOCO_ENV`, which axa still reads.
- `db reset`, `db down` and `db truncate` refuse. The service does not migrate on boot.
- A missing file under `/static` is a `404`. It was a `200` with the fallback page.
- `Access-Control-Allow-Origin: *` is gone, as is `X-Powered-By`. Every response now has `X-Content-Type-Options`, `X-Frame-Options` and `Referrer-Policy`, and production has HSTS and a 60-second request timeout.
- A template change needs a restart: the hot reload came with Loco.
- Development binds `localhost`, not `0.0.0.0`. Set `BINDING` to change it.

### Fixed

- With the database down, `/dashboard` said "0 unpublished events", "No wards configured" and "No audit entries", which read as all clear. Each panel now says the database cannot be reached, and logs a warning. Against a database that does not answer, the three panels are read at once, so the page waits one connect timeout rather than three.
- Production boots. `config/production.yaml` quoted its port, which Loco 1.2 refused, and required a `404.html` that was never in the repository.

## [Unreleased]

### Changed
- `loco-rs` 1.2 and `sea-orm` 2.0 (DEP-2), with Loco's default features off (no `auth`, no `db-sqlite`). Template data goes through `tpl::json!`, which writes plain numbers because Tera 2 cannot compare `serde_json`'s `arbitrary_precision` numbers.

### Fixed
- The application could not start: `mailer.smtp` lacked `host`, `queue.kind: Null` is not valid in Loco 0.14, Loco's default routes duplicated `/_health`, and no Tera view engine was installed, so every page returned 500. `/_ping` is now served by this app.
- All 13 smoke tests now pass with `DATABASE_URL` set.

## [0.2.0] — 2026-05-31

Paired with PAS Axum **v0.44.0** Option C identity delegation. The
`patients` table no longer exists in the shared schema, so the
frontend's patient projection moves to an HTTP client against
`person-service` (`:5180`).

### Added

- `src/services/person_api.rs` — reqwest client with
  `list_persons(limit)` and `get_person(id)` against
  `PERSON_SERVICE_URL` (defaults to `http://localhost:5180`).
  Tolerates both PAS-envelope (`{ success, data }`) and bare-array
  upstream response shapes. 3 inline unit tests.

### Changed

- `src/models/patient.rs` — entire module rewritten. The local
  `patients` sea-orm projection is gone; `list_active_patients` and
  `find_patient_by_id` now delegate to `services::person_api` and
  translate the upstream `Person` JSON into the existing
  `PatientCard` / `PatientDetail` view-models so the templates stay
  unchanged. `list_active_patients` returns an empty `Vec` on
  upstream failure (best-effort dashboard render). 5 inline unit
  tests cover the name / identifier / telecom / address extractors
  including FHIR `line[]` arrays and legacy `line1` strings.
- `controllers/patients.rs`, `controllers/admissions.rs`,
  `controllers/appointments.rs`, `controllers/letters.rs` — call
  sites lose the `&ctx.db` argument since the new model functions
  source their data over HTTP.

### Removed

- Sea-orm entity for `patients` (the table no longer exists after
  PAS v0.44 destructive migration).

## [0.1.0] — 2026-05-24

First release. A Loco-rs front-end for the Patient Administration
System, served separately from the PAS Axum API on port 5150.

### Added — page surface

- **Ops dashboard** at `GET /dashboard` — full server-side render with
  four Lily-marked-up panels (ward occupancy, RTT breaches, outbox
  unpublished count, last 10 audit rows). HTMX polls each panel
  fragment every 10s with a small live-indicator dot during in-flight
  requests; first paint works without JavaScript.
- **Patient list + detail** at `GET /patients` and `GET /patients/{id}`.
- **Ward detail** at `GET /wards/{id}` — beds with current occupants,
  links to patient pages.
- **RTT cockpit** at `GET /rtt` — active 18-week pathways sorted
  worst-breach-first with weeks-waiting + breach badges.
- **Admission form** at `GET/POST /admissions/new` — patient + bed
  pickers; submit calls the PAS Axum API.
- **Appointment booking** at `GET/POST /appointments/new` — single
  flat slot picker (14-day horizon) + patient picker.
- **Letter composer** at `GET/POST /letters/new` — template + patient
  + channel pickers; renders the generated letter inline.
- **Health probe** at `GET /_health` — `{ service, version, database }`.

### Added — write-flow architecture

Every POST handler proxies through the PAS Axum REST API
(`POST /api/admissions`, `POST /api/slots/{id}/book`,
`POST /api/letters/generate`) so audit rows + outbox events land in
the system of record. patient-administration-system-frontend never writes directly to the shared
DB; it only reads via sea-orm.

`services/pas_api.rs` carries a thin reqwest client (10s timeout) with
a `PasApiError` enum (HTTP / parsed non-2xx status / malformed body).
Base URL via `PAS_API_URL` env var, default `http://localhost:8080`.

### Added — security

- **CSRF middleware** (`src/csrf.rs`) — double-submit-cookie pattern on
  every POST form. `pas_csrf` cookie carries a 128-bit UUID with
  `SameSite=Strict; HttpOnly; Path=/`, mirrored as a hidden
  `csrf_token` form field. Verification uses a constant-time byte
  comparison; mismatch returns HTTP 400 before any side effects.
- **`PAS_COOKIE_SECURE` env var** — set to `1` / `true` / `yes` in
  production so the cookie also carries the `Secure` flag. Off by
  default so local-dev over plaintext HTTP still works.

### Added — design system

Every template uses Lily Design System *headless* HTML class names
(`header`, `footer`, `panel`, `data-table*`, `badge`, `alert`, `code`).
Lily ships zero CSS — all styling lives in
`assets/views/layouts/main.html`'s `<style>` block. Swap that block for
Tailwind / Sass / anything else without touching the templates.

### Added — tests

- 9 unit tests on the `csrf` module (constant-time compare,
  ensure/verify paths, `Secure`-flag env-var toggle).
- 13 integration smoke tests in `tests/dashboard_smoke.rs` covering:
  dashboard chrome + Lily markup, HTMX fragment isolation, patient
  list, RTT cockpit, admission/appointment/letter forms (incl.
  CSRF: GET sets cookie + hidden field, POST without valid csrf
  returns 400), unknown-ward 404, `/_health` JSON shape.
- All gated on `DATABASE_URL` so `cargo test` works offline.

### Added — operational

- Cargo workspace integration: `patient-administration-system-frontend` is a sibling of
  `patient-administration-system-rust-crate` under one root, sharing
  the migration crate by path and a single `target/` build cache.
- Dep audit clean — no unused direct or dev dependencies.

[0.1.0]: https://github.com/joelparkerhenderson/patient-administration-system/releases/tag/patient-administration-system-frontend-v0.1.0
