---
name: patient-administration-system-skill
description: How to install, run and use the Patient Administration System (PAS), an administrative (not clinical) NHS Wales system for appointments, escalating reminders and replies, waiting lists and RTT clocks, transport and virtual-visit requests, and fairness measurement, with a Rust Axum API and a SvelteKit UI. Use when someone wants to start it, call its REST/FHIR/HL7 API, understand its safeguards, or diagnose a startup or sign-in problem. Not for changing the code (see patient-administration-system-maintainer-skill).
---

# Using the Patient Administration System

An **administrative, not clinical** system: no diagnoses, prescriptions or vitals. It manages appointments, reminders
that escalate (7 days, 4 days, 3 days, 24 hours; text, WhatsApp, email or portal; English or Welsh), replies that act
(confirm, cancel, ask for another time, ask for help), waiting lists and RTT clocks, virtual visits, transport
requests, and the measurement that shows whether any of it is fair. Identity (`Patient`) and workforce
(`Practitioner`) are **delegated over HTTP** to `person-service` (`:5180`) and `worker-service` (`:5181`); the PAS holds
only opaque `person_id` / `worker_id` UUIDs. REST, FHIR R5 and HL7 v2 (HTTP and MLLP) are supported.

**Status:** built and tested, not yet in use with real patients. Remaining work is mostly people and contracts (clinical
safety officer, DPIA sign-off, carriers, penetration test, translation review): `governance/path-to-production.md`,
`tasks.md`, and the generated `spec/14-implementation-status.md`. Nothing is published to a registry. Where this skill
and a repo document disagree, the document wins.

## Run it (development)

Needs the Rust toolchain in `rust-toolchain.toml` (1.100.1), Node 26 with pnpm, and Podman (not Docker).
Full steps: `INSTALL.md`.

```sh
podman compose -f podman/compose.yml up -d          # PostgreSQL 19, Keycloak 26.8, Valkey 9; PAS_PG_PORT=5442 PAS_KEYCLOAK_PORT=8190 if busy
export DATABASE_URL=postgres://pas:pas_dev_password@localhost:5432/pas
cargo run -p patient-administration-system-migrations --bin pas-migrate -- up
cargo run -p patient-administration-system --bin patient-administration-system   # API on :8080, Swagger UI at /swagger-ui/
cd patient-administration-system-ui-with-svelte && cp .env.example .env && pnpm install && pnpm run dev   # UI on :5173
```

- Per-user authentication (recommended): `sh scripts/dev-auth.sh` in its own terminal, then start the API with
  `PAS_PASETO_KEYS_URL=http://127.0.0.1:8195/keys.json PAS_REQUIRE_AUTH=true`. Without those it runs in trusted-caller mode:
  fine on a laptop, never in a pilot.
- Development Keycloak realm `pas`: users `patient`/`patient`, `admin`/`admin` (development only; `admin` also needs a
  one-time code, development key in the README).
- Two other pieces: `patient-administration-system-frontend/` is a server-rendered ops dashboard parallel to the SvelteKit
  UI; the Swift and Kotlin patient apps use demo data only.
- Every operator switch is in `operations/runbook.md` (`PAS_REQUIRE_UPSTREAMS`, `PAS_REMINDERS_ENABLED`,
  `PAS_QUIET_HOURS`, `PAS_NOSHOW_SCORE`, `PAS_ANALYTICS_QUERY_BUDGET`, ...). Deployment: `operations/deployment.md`;
  backup: `operations/backup-and-restore.md`.

## Using the API

Swagger UI at `/swagger-ui/`; the routes are under `patient-administration-system-with-rust/src/api/rest/routes/`; the
OpenAPI document is `spec/openapi.json`. Do not guess a path: read those. Reply links and offers are single-use hashed
tokens: GET reads, POST acts; every action is idempotent and audited.

## Safeguards that are by design, so do not "fix" them

- **Support only.** A score never reduces what a patient is offered, reorders or withholds a slot, overbooks or delays a
  contact. The optional no-show score is off until `PAS_NOSHOW_SCORE=true` plus approved fairness and clinical-safety
  reviews, starts each clinic in shadow, and staff see a band with reasons, never a percentage (`governance/noshow-model.md`).
- **A miss triggers contact, never discharge.** A cancel on an urgent pathway is held for a person.
- **Consent first.** Opt-outs and quiet hours (21:00 to 08:00 clinic time by default) are enforced at the one choke point
  every message passes.
- **Privacy-safe analytics.** Small cells are hidden (k never below 5, default 10), no identifiers, a per-caller daily
  query budget.
- Error text from the API or a carrier never reaches the UI's error page; the UI shows its own translated text.
- 52 locales (21 language catalogues in the mobile apps); Welsh and the rest are first drafts awaiting fluent review (`governance/translation-review.md`). Never call
  one reviewed.

## Troubleshooting

- Port clash on 5432/8080/8190: set `PAS_PG_PORT`, `PAS_KEYCLOAK_PORT`, `PAS_REDIS_PORT`, and pass the same ones to every
  later `podman compose up`, or a container is recreated on the default port and may take the database down.
- `DATABASE_URL` unset or schema missing: run the `pas-migrate ... up` step; check `podman ps`.
- Replies or sign-in failing: check the Keycloak and token-key URLs; start from `operations/runbook.md`.
- A test or demo that depends on time of day (quiet hours): set `PAS_QUIET_HOURS=off`.

## Where the docs are

`README.md`, `INSTALL.md`, `spec/index.md` (functional requirements `FR-n` in `spec/06`), `governance/` (clinical safety,
DPIA, model cards), `operations/`, `docs/faq`, `CHANGELOG.md`, `llms.txt`. For changing the repository use
`patient-administration-system-maintainer-skill`.
