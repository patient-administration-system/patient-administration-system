# RESTful API Reference

This document is the architectural reference for the PAS HTTP layer: the response envelope, error mapping, authentication contract, and the headline request/response shapes. **For the full endpoint route list, see the table in [`README.md`](../README.md#api-endpoint-reference).**

> **v0.44.0 Option C delegation.** `/api/patients/*`, `/api/practitioners/*`, `/fhir/Patient/*`, `/fhir/Practitioner/*`, and every PID-bearing HL7 v2 trigger become **thin proxies** over `person-service` / `worker-service`. The wire shape the PAS exposes is unchanged (historical clients keep working byte-for-byte); the handler body shrinks to "translate body → call upstream → translate response → return". `POST /api/patients/{id}/merge-into/{target_id}` and `GET /api/patients/{id}/replaces` are **removed** — those operations move entirely to the upstream `POST /api/persons/merge` and the upstream `/fhir/Person/{id}` `link[type = "replaced-by"]` representation respectively. Two new inbound webhooks land at `POST /api/upstream/person-merged` and `POST /api/upstream/worker-merged` (HMAC-verified) so upstream merges can propagate to PAS-owned rows. A new error variant `Error::Upstream → 503 + UPSTREAM_UNAVAILABLE` surfaces transport / TLS / DNS / read failures from the two upstream HTTP calls. See `spec.md` §4.0, §6.7, §13 Layer 11.

## Library API

The PAS crate exposes a Rust library API mirroring the module layout under `src/`. See `AGENTS/models.md` for domain types.

- **Models** (`domain/src/models/`): `Patient`, `HumanName`, `Identifier`, `Practitioner`, `Department`, `Facility`, `Ward`, `Room`, `Bed`, `BedStatus`, `Encounter`, `EncounterClass`, `EncounterStatus`, `Admission`, `Transfer`, `Discharge`, `BedAssignment`, `Schedule`, `ScheduleOwner`, `Slot`, `SlotStatus`, `Appointment`, `AppointmentStatus`, `Referral`, `WaitlistEntry`, `Priority`, `RTTPathway`, `RTTClockEvent`, `compute_active_weeks`, `LetterTemplate`, `GeneratedLetter`, `Account`, `Charge`, `Invoice`, `Payment`, `Money`, `Iso4217`, `Consent`.
- **Services** (`src/{adt, scheduling, waitlist, resources, billing, communication}/`): each takes a `DatabaseConnection` and `Arc<dyn EventPublisher>` and orchestrates the state machine inside one transaction with audit + outbox writes.
- **Persistence** (`src/db/`): row types, repositories, literal SQL through `db::sql`, transactional outbox, audit log.
- **Streaming** (`src/streaming/`): `EventPublisher` trait, `InMemoryEventPublisher`, `FluvioEventPublisher` stub, `DomainEvent`, `dispatcher::run` / `dispatcher::tick`.
- **Validation, privacy, observability, config**: in their respective modules.

## Response Envelope

All REST endpoints (everything under `/api/`) return the first form on success and an RFC 9457 problem (`application/problem+json`, built by `api::problem` with `axa-problem`) on a refusal or failure. `code` is the machine-readable code, in lowercase snake case as axa writes its own (`not_found`, `validation`, `bad_request`); `detail` is safe to show the caller. Handlers take `Json`, `Path` and `Query` from `axa::extract`, never from `axum` (FHIR routes, which answer `OperationOutcome`, keep Axum's), so a malformed request is a problem too; an optional body is `api::rest::extract::OptionalJson`:

```json
{ "success": true, "data": { ... } }
{ "type": "about:blank", "title": "Not Found", "status": 404, "detail": "...", "code": "not_found" }
```

FHIR endpoints (`/fhir/...`) return canonical FHIR resources on success and FHIR `OperationOutcome` JSON on failure.

## Lists and their next page

A list route takes `?limit=` (1 to 500; each route has its own default) and `?cursor=`. Its response is the envelope with `meta`:

```json
{ "success": true, "data": [ ... ], "meta": { "limit": 100, "returned": 100, "truncated": true, "next": "/api/referrals?status=received&cursor=..." } }
```

`truncated` says more rows exist. `next` is the path and query of the next page, and the response carries the same as `Link: <...>; rel="next"`; the last page has neither. There is no total. A cursor is signed (`PAS_CURSOR_KEY`) over its position, the path and every query parameter but `cursor` and `limit`, so it works only on the list and filters it came from, and `limit` may change between pages. A bad limit or cursor is a `422` problem with `code` `unprocessable_entity`. A handler takes a `paging::Page` from the original URI, asks its service for `page.rows()` (one row more than the limit, from the cursor's offset), and answers with `ok_cursor_page`. Order every paged query by something that ends in a unique column, so that the pages are stable. `GET /api/tolerances/status`, `GET /api/print-queue` and a validation campaign's items take a `limit` but have no next page.

## HTTP Status Code Mapping

The handler maps `crate::Error` variants deterministically:

| `Error` variant            | REST status | REST code                  | FHIR status |
| -------------------------- | ----------- | -------------------------- | ----------- |
| `NotFound`                 | 404         | `NOT_FOUND`                | 404 (`not-found`)  |
| `Validation`               | 400         | `VALIDATION`               | 400 (`invalid`)    |
| `Fhir`                     | 400         | `FHIR`                     | 400 (`invalid`)    |
| `Conflict`                 | 409         | `CONFLICT`                 | 409 (`conflict`)   |
| `InvalidStateTransition`   | 409         | `INVALID_STATE_TRANSITION` | 409 (`conflict`)   |
| `Database`                 | 500         | `DATABASE`                 | 500 (`exception`)  |
| `Search`                   | 500         | `SEARCH`                   | 500 (`exception`)  |
| `Streaming`                | 500         | `STREAMING`                | 500 (`exception`)  |
| `Render`                   | 500         | `RENDER`                   | 500 (`exception`)  |
| `Config`                   | 500         | `CONFIG`                   | 500 (`exception`)  |
| `Internal`                 | 500         | `INTERNAL`                 | 500 (`exception`)  |

Success responses use `200 OK` (or `204 No Content` for `DELETE /fhir/Patient/:id`).

## Authentication

Per-user authentication uses offline-verified PASETO v4.public tokens (`PAS_PASETO_KEYS_URL`; `PAS_REQUIRE_AUTH=true` refuses to start without it), with ABAC rules (`access=admin`, `svc=true`, `role=aggregates-only`, `integration=<name>`). See `spec/09-api-surface.md`.

When `PAS_PASETO_KEYS_URL` is unset and `API_TOKEN` is set, every `/api/*` request — except `/api/health` — must carry `Authorization: Bearer <token>` matching the configured value. Mismatched or missing tokens return a `401` problem with `code` `unauthorized`. The bearer middleware is closer to the handlers than CORS/trace/compress, so a 401 still has the response middleware applied to it.

When both are unset, the API runs in **trusted-caller mode** with a startup `warn!` log (development laptops only).

## User Context

User context for the audit log is taken from headers on every state-changing request:

- `X-User-Id` — caller identity string
- `X-User-Ip` — caller IP
- `X-User-Agent` — caller user-agent string

All three are optional. In trusted-caller and shared-token mode they are the caller's own claim; with per-user authentication the id is the verified subject (NFR-16) and, for anyone but a trusted service (`svc=true`), the IP and user-agent are replaced with the connection's peer address and the request's `User-Agent` (NFR-44). An `X-User-Ip` that is not an IP address is never recorded.

## CORS

Configurable via `CORS_ORIGINS` env var (comma-separated allowlist). Empty/unset = permissive with a startup warn; otherwise restricts to the listed origins.

## Headline Request / Response Shapes

### Admit

`POST /api/admissions`

```json
{ "person_id": "<uuid>", "bed_id": "<uuid>" }
```

Response:

```json
{
  "success": true,
  "data": {
    "encounter":      { "id": "...", "status": "in_progress", "class": "inpatient" },
    "admission":      { "id": "...", "bed_id": "...", "admitted_at": "..." },
    "bed_assignment": { "id": "...", "bed_id": "...", "released_at": null }
  }
}
```

### Transfer

`POST /api/admissions/:id/transfer`

```json
{ "new_bed_id": "<uuid>" }
```

### Discharge

`POST /api/admissions/:id/discharge` — empty body.

### Book a slot

`POST /api/slots/:id/book`

```json
{ "person_id": "<uuid>" }
```

Response: the created `Appointment` (status=`booked`, slot_id populated).

### Add to waitlist

`POST /api/waitlist`

```json
{
  "person_id":      "<uuid>",
  "target_service": "cardiology",
  "priority":       "urgent",
  "referral_id":    null
}
```

### Start an RTT clock

`POST /api/rtt/start`

```json
{ "person_id": "<uuid>", "target_service": "cardiology" }
```

Response: the created `RTTPathway`. `breach_weeks` defaults to `PAS_RTT_BREACH_WEEKS` (18 when unset; FR-255).

### Generate a letter

`POST /api/letters/generate`

```json
{
  "template_id":    "<uuid>",
  "person_id":      "<uuid>",
  "appointment_id": "<uuid>",
  "channel":        "email",
  "extra":          { "appointment_date": "2026-06-15" }
}
```

The Tera render uses the patient object as a top-level context variable plus any keys in `extra`. Any value referenced in `template.required_variables` must be present in `extra` or render fails with `400 VALIDATION`.

### Post a charge

`POST /api/charges`

```json
{
  "account_id":      "<uuid>",
  "encounter_id":    null,
  "appointment_id":  "<uuid>",
  "code":            "99213",
  "description":     "Office visit, established patient",
  "amount_value":    "120.00",
  "amount_currency": "USD"
}
```

Money fields are split into `amount_value` (string decimal) + `amount_currency` (ISO-4217 code) at the wire layer so JSON numbers can never lose precision. The handler reconstitutes `crate::models::Money` server-side.

## Source Files

- `src/api/mod.rs` — `ApiResponse`, `ApiError`.
- `src/api/rest/mod.rs` — re-exports `router`, `AppState`, `RateLimits`, `with_rate_limits`.
- `src/api/rest/handlers.rs` — every REST handler.
- `src/api/rest/routes/` — the route table, one file per area (single source of truth in code).
- `src/api/rest/state.rs` — `AppState` (services + DB + publisher).
- `src/api/rest/user_auth.rs` — who may call: per-user tokens, services, integrations, carriers, and the shared token.
- `src/api/fhir/handlers.rs` — FHIR R5 handlers.
- `src/api/fhir/resources.rs` — bidirectional converters between FHIR JSON and `crate::models`.
- `src/api/fhir/operation_outcome.rs` — FHIR `OperationOutcome` error envelope.
- `src/api/fhir/routes.rs` — FHIR route table.

## See Also

- [../README.md](../README.md#api-endpoint-reference) — full endpoint table (the single source of truth for routes)
- [architecture.md](architecture.md) — layered design + error-variant-to-HTTP mapping
- [models.md](models.md) — domain types behind the JSON shapes
- [matching.md](matching.md) — scheduling overlap, booking concurrency, RTT clock
- [testing.md](testing.md) — integration test catalogue
