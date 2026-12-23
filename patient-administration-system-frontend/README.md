# patient-administration-system-frontend

Axum and [axa](https://github.com/publicprojects-io/axa) front-end for the Patient Administration System (PAS).

Stack: **Axum + axa + Tera + HTMX + [Lily Design System](https://github.com/LilyDesignSystem/lily)**.

## What this is

A separate web app — *not* a replacement for the existing PAS Axum API server. The two work together:

| Role | Crate | Port | Owns |
|------|-------|------|------|
| System of record (REST + FHIR + HL7 v2) | `patient-administration-system` (Axum) | `8080` | All writes, audit, outbox dispatcher |
| Human-facing UI | `patient-administration-system-frontend` (Axum and axa) | `1241` | Dashboard, patient pages, server-side Tera, HTMX live-refresh |

Both binaries share:
- The same PostgreSQL database
- The same migration crate (`patient-administration-system-migrations`) — apply migrations once via `pas-migrate up` and both apps see the schema

## Layout

```
patient-administration-system-frontend/
├── Cargo.toml              axa + axum-extra + tera + sqlx + reqwest + …
├── assets/
│   ├── views/
│   │   ├── layouts/main.html
│   │   ├── dashboard/{index,_wards,_outbox,_audit}.html
│   │   ├── patients/{index,show}.html
│   │   ├── wards/show.html
│   │   ├── rtt/index.html
│   │   ├── admissions/new.html
│   │   ├── appointments/new.html
│   │   └── letters/new.html
│   └── static/                   served at /static/...
└── tests/
    ├── main.rs                   folded integration test binary
    └── main/
        ├── dashboard_smoke.rs    integration tests (gated on DB_URL)
        ├── forms.rs              form validation and list-limit tests
        └── request_id.rs         X-Request-Id propagation tests
```

## Run

```bash
# 1. Apply migrations once via the existing PAS migration CLI.
cd ../patient-administration-system-with-rust
DATABASE_URL=postgres://pas:pas_dev_password@localhost:5432/pas \
  cargo run --bin pas-migrate -- up

# 2. Boot the front-end.
cd ../patient-administration-system-frontend
DB_URL=postgres://pas:pas_dev_password@localhost:5432/pas \
  cargo run -- start

# Browse to http://localhost:1241/dashboard
```

## Routes

| Method | Path | Description |
|--------|------|-------------|
| GET    | `/_health` | What is running (`{ service, version, database }`); `200` even when the database is down. Not a probe |
| GET    | `/_health/live` | Liveness: the process answers, with no database call |
| GET    | `/_health/ready` | Readiness: `503` naming `database` while it cannot be reached, and from the moment shutdown begins |
| GET    | `/_health/startup` | Startup: `503` until the database has answered once, then `200` for good |
| GET    | `/dashboard` | Ops dashboard — full page render |
| GET    | `/dashboard/wards` | HTMX fragment: ward occupancy |
| GET    | `/dashboard/outbox` | HTMX fragment: unpublished outbox count |
| GET    | `/dashboard/audit` | HTMX fragment: last 10 audit rows |
| GET    | `/patients` | Patient list |
| GET    | `/patients/{id}` | Patient detail |
| GET    | `/wards/{id}` | Ward detail (beds, occupants) |
| GET    | `/rtt` | RTT cockpit — active pathways with weeks-waiting + breach flags |
| GET    | `/admissions/new` | Admission form (patient + bed pickers) |
| POST   | `/admissions/new` | Submit admission (CSRF-protected; calls `POST /api/admissions`) |
| GET    | `/appointments/new` | Booking form (slot + patient pickers) |
| POST   | `/appointments/new` | Submit booking (CSRF-protected; calls `POST /api/slots/{id}/book`) |
| GET    | `/letters/new` | Letter compose form (template + patient + channel pickers) |
| POST   | `/letters/new` | Generate letter (CSRF-protected; calls `POST /api/letters/generate`) |

All write flows (POST endpoints) go through the PAS Axum API so audit + outbox events land in the system of record. patient-administration-system-frontend never writes directly.

**Who looked (FR-277).** Each page that shows a person tells the PAS first (`POST /api/audit/reads`), and shows nobody when that cannot be recorded. So the pages need `PAS_API_URL` to read, not only to write. The audit log names the signed-in person when `PAS_DASHBOARD_USER_HEADER` says which header the sign-in proxy puts them in; without it, it says that nobody was named.

**Asking twice (FR-277).** Each form carries a key, so that a request sent again is done once. When the PAS does not answer in time, the page says that it does not know whether it was done, and offers to ask again.

## Environment variables

| Var | Default | Purpose |
|-----|---------|---------|
| `DB_URL` | the local PAS database; required in production | PostgreSQL connection string (same DB as PAS Axum). In production it must set `sslmode` to `require`, `verify-ca` or `verify-full`, unless it is a loopback address or `DB_ALLOW_INSECURE=true` |
| `APP_ENV` | `development` in a debug build, `production` in a release build | `production` turns on HSTS and refuses to boot without `DB_URL` |
| `HTTP_CONTENT_SECURITY_POLICY` | the policy in `src/app.rs` | Replaces the `content-security-policy` header. Every environment sends the same one, so a page that breaks under it breaks in development first |
| `PORT` | `1241` | The port to listen on |
| `BINDING` | `localhost`; `0.0.0.0` in production | The address to listen on |
| `PAS_DASHBOARD_BEHIND_SIGN_IN` | unset | These pages have no sign-in. In production, `start` refuses an address other than loopback unless this is `true`: set it only when a sign-in proxy, or a network only operators reach, stands in front (DASH-1) |
| `PAS_DASHBOARD_USER_HEADER` | unset | The header in which the sign-in proxy names the person, for example `X-Forwarded-User`. The PAS's audit log then says who looked and who changed something. Set, a page asked for without it is refused (`403`), because it did not come through the proxy. The proxy must remove what a browser sends in that header |
| `PAS_API_URL` | `http://localhost:8080` | Base URL for the PAS Axum API: every write flow, and the record of each page that shows a person |
| `PAS_API_TOKEN`, `PAS_API_TOKEN_FILE` | unset | The bearer token for the PAS API; the file is read again for each call |
| `PERSON_SERVICE_URL`, `PERSON_SERVICE_TOKEN`, `PERSON_SERVICE_TOKEN_FILE` | `http://localhost:5180`, unset, unset | Where names come from, and the token for it |
| `PAS_TIMEZONE` | unset: UTC, named on the page | The clinic's IANA time zone, the same as the PAS API's. Times on the pages are on this clock. A name that is not a time zone stops the server at start |
| `PAS_COOKIE_SECURE` | follows the environment | The `pas_csrf` cookie carries the `Secure` flag (HTTPS-only) everywhere production-like, and not in development or test, so plaintext-HTTP localhost works. `1` / `true` / `yes` turns it on and `0` / `false` / `no` turns it off, whatever the environment. |

Run `patient-administration-system-frontend check` with a deployment's settings before starting it. It prints what the service will use, needs no database, and fails on a setting that makes no sense.

## Security — CSRF on write forms

The three POST routes are protected by a double-submit-cookie pattern in `src/csrf.rs`:

1. On every form `GET`, the handler reads or mints a `pas_csrf` cookie (`SameSite=Strict; HttpOnly; Path=/`, value = 128-bit UUID) and embeds the same token as a hidden `csrf_token` input.
2. On `POST`, the handler compares the form field against the cookie via a constant-time byte comparison. Any mismatch (or missing cookie) returns HTTP 400 *before* any side effects.
3. In production the cookie also carries the `Secure` flag, with no setting needed.

`SameSite=Strict` + `HttpOnly` mean a third-party site can neither read the cookie nor cause it to be sent on a cross-origin POST, so an attacker has no way to supply a matching token.

## Design system

Every template uses Lily Design System headless HTML class names. Lily provides:

- `header` / `footer` for page chrome
- `panel` (with `role="region"`) for dashboard cards
- `data-table` / `data-table-head` / `data-table-body` / `data-table-row` / `data-table-th` / `data-table-td` for tables
- `badge` (with `data-status="ok|warn|error"`) for status indicators
- `alert` (with `role="status"`) for inline diagnostics + empty states
- `code` for inline code

Lily is *headless* — zero CSS — so all the styling lives in `assets/static/css/app.css`, and HTMX is served from `assets/static/js`. Nothing is inline and nothing comes from another origin, so the page policy allows only this service (AXA-2); run the binary from this folder, or the pages lose their styles and HTMX. Swap that file for Tailwind, a Sass build, or any other styling without touching the templates.

## Why a separate crate

- Lets the PAS Axum binary stay focused on the API/integration surface (~85 REST routes, FHIR R5, HL7 v2 over HTTP + MLLP) without growing a templating dependency tree.
- The app can be deployed independently (different replicas, different scaling profile).
- Front-end iteration doesn't risk the integration test gauntlet (`cargo test --lib` in the PAS crate stays at 308 passing).

## Status — v0.2.0

**Workspace gates all green**: `cargo build --workspace --all-targets`, `cargo test --workspace --lib`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check --all`. Originally written with Loco 0.14.1 and sea-orm 1.1; now uses axa (FR-205) with sqlx (SQLX-1).

- Unit tests + integration smoke tests folded into `tests/main.rs` (`tests/main/{dashboard_smoke,forms,request_id}.rs`, DB tests gated on `DB_URL`).
- Dep audit clean — no unused direct or dev dependencies.

Patterns the crate uses:
- **`src/app.rs`** holds plain functions: `config`, `context`, `routes`, `router`, `run`. `db reset`, `db down` and `db truncate` refuse, because this crate never changes the shared PAS schema.
- **`Extension(v): Extension<Views>`** on every page handler, and `v.render("template.html", data)` with `data` as `json!({...})`. Tera reads the templates from `assets/views/` at boot.
- **`Routes::new().prefix("/x").add("/y", get(handler))`** for routing; routes are aggregated in `App::routes`.

Not in v0.2.0:
- No login / session middleware. In production the service will not listen beyond loopback unless `PAS_DASHBOARD_BEHIND_SIGN_IN=true` says something in front signs operators in (DASH-1). CSRF is in place so the foundation for authenticated write flows is ready.
- Static assets live in `assets/static/` (`css/app.css` and `js/htmx-2.0.3.min.js`).

## See also

- [`../README.md`](../README.md) — workspace-level README.
- [`../CHANGELOG.md`](../CHANGELOG.md) — workspace-level changelog coordinating member-crate releases.
- [`../patient-administration-system-with-rust/AGENTS.md`](../patient-administration-system-with-rust/AGENTS.md) — orientation for the PAS Axum API server; the system-of-record contract (response envelopes, audit log, outbox events) that every write flow here proxies into.
- [`../patient-administration-system-with-rust/AGENTS/restful.md`](../patient-administration-system-with-rust/AGENTS/restful.md) — REST shape that this front-end's reqwest client consumes (`POST /api/admissions`, `POST /api/slots/{id}/book`, `POST /api/letters/generate`).
