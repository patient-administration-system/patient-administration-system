# Patient Administration System — Independent Audit, Investigation, Assessment, and Advice

- **Date:** 2026-11-30
- **Repository:** `patient-administration-system` (HEAD `4034223`, with uncommitted working-tree changes present at review time)
- **Scope:** Full-monorepo specification-driven audit covering `spec/`, `patient-administration-system-with-rust/` (`src/`, `domain/`, `migrations/`, `load/`), `patient-administration-system-frontend/`, `patient-administration-system-ui-with-svelte/`, `patient-administration-system-mobile-app-with-swift/`, `patient-administration-system-mobile-app-with-kotlin/`, `.github/workflows/`, `podman/`, `scripts/`, `governance/`, and `operations/`.
- **Method:** Read every document in `spec/` first as the source of truth, inspected implementation source code directly across all five subprojects, audited CI/CD/container/operations/governance artefacts, and executed available verification suites.

---

## 1. Executive Assessment

**Verdict: Not ready for live patient deployment; ready for a hardened synthetic-data rehearsal once the Critical and High defects below are resolved.**

This repository demonstrates unusually strong engineering discipline for an open-source healthcare system: a clean domain crate isolated from I/O, parameterized raw SQL with no SQL injection found, rigorous accessibility and i18n automation in the SvelteKit UI, strict CSP/security headers, optimistic concurrency (`If-Match`) on core mutations, support-only schema guards (`NFR-11`), checked-arithmetic lints, and candid governance self-assessment (`governance/path-to-production.md`, DTAC v2.0).

However, direct code inspection revealed **severe runtime, security, privacy, and operational defects** where components interact:

1. **Broken production integration paths:**
   - The HL7 v2 MLLP listener dispatches frames into the HTTP bearer-auth-wrapped router with no credentials, returning raw HTTP 401 RFC 9457 JSON onto the TCP socket as an HL7 ACK whenever `PAS_REQUIRE_AUTH=true`.
   - `main.rs` passes the same external publisher chain to both `AppState` and `OutboxDispatcher`, causing double delivery of every domain event with mismatched event IDs and payloads.
   - The SvelteKit reminder template editor (`PUT /api/letter-templates/{id}`) omits `If-Match` and always fails with HTTP 428 against the real API.
   - `AppState` never rewires `state.ladder` when `person_client`, `sms_provider`, `portal_base_url`, or channel senders are attached.
   - The Rust operator frontend (`patient-administration-system-frontend`) has no authentication, sends no credentials or `X-On-Behalf-Of` to the PAS API, and renders raw upstream errors into HTML.
2. **Patient-safety and privacy hazards:**
   - Default `LoggingTransportClient` fabricates `"booked"` rides with invented pickup windows when no real transport provider exists.
   - `propagate_person_merge` updates only 10 of ~39 `person_id` tables (dropping `patient_channel_optouts`, communication profiles, suspected conditions, etc.), and commits `upstream_inbox` outside the merge transaction so failed merges are silently dropped on retry.
   - SvelteKit `/my/appointments`, `/appointments`, and `/schedule` display appointment times in raw UTC (`iso.slice(11, 16)`) — 1 hour wrong during British Summer Time — while reply links (`/r/[token]`) display local clinic time.
   - `LogSmsProvider`, `LogMessageSender`, and SvelteKit's `pas.ts` error logger write PII and plaintext single-use reply/offer tokens to logs.
   - Keycloak's `browser-mfa` flow only challenges role `staff`, while the UI grants full staff + admin access to `admin` alone (creating an MFA bypass for `admin`-only accounts).
   - Analytics suppression leaks small cells via published totals (`G3`), and the daily query budget has a TOCTOU concurrency race.
3. **Supply-chain, operational, and governance blockers:**
   - `.github/workflows/release.yml` publishes attested GHCR images on any `v*.*.*` tag without requiring `ci-ok` or `main`-branch ancestry.
   - `scripts/backup.sh` truncates existing backup files to 0 bytes on a failed `pg_dump`, and `scripts/restore-test.sh` runs `string_agg` over every table on the live database and invokes `pg_restore` without `--exit-on-error`.
   - Mobile apps have zero CI coverage, unbuilt NFR-37/NFR-38 BYOD/MDM protections, incomplete NFR-35 enforcement, and Swift `URLSession.shared` disk caching.
   - Multiple governance and spec documents (`spec/12-compliance.md`, `governance/dpia.md`, `governance/data-flow.md`, `operations/deployment.md`, `SECURITY.md`) materially contradict the live codebase, and the current working tree fails CI doc/link checks.

---

## 2. Verification Baseline (Empirical Results)

| Check | Command | Outcome | Notes |
|---|---|---|---|
| Rust formatting | `cargo fmt --all -- --check` | **PASS** | 0 diffs |
| Rust Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | 0 warnings across all 5 crates |
| Rust domain + migrations + frontend unit tests | `cargo test -p patient-administration-system-domain` / `migrations` / `frontend --lib` | **PASS** | 277 domain, 29 frontend, migrations passed |
| Rust non-DB contract & guard tests | `licence_files*`, `personal_data_inventory`, `qual40`, `qual33`, `qual52`, `qual8`, `sec1`, `new25`, `qual17` | **PASS** | 30 passed, 0 failed |
| Rust server `--lib` unit tests | `cargo test -p patient-administration-system --lib` | **467 pass / 18 sandbox-blocked** | All 18 failures are loopback TCP (`127.0.0.1`) tests blocked by sandbox network isolation (`webhook`, `person_client`, `probe`, `worker_client`) |
| Checked-arithmetic review script | `python3 scripts/check-checked-arithmetic.py` | **PASS (with debt)** | 0 new problems; 11 `RCA-ENF-7` hits held in `scripts/rca-input-baseline.txt` |
| Schema map check | `python3 scripts/generate-schema-map.py --check` | **PASS** | 84 tables match `personal-data-inventory.csv` |
| Hazard log check | `python3 scripts/check-hazard-log.py` | **PASS (no `--base`)** | 0 hazards without named test |
| NFR test check | `python3 scripts/check-nfr-tests.py` | **PASS** | 38 NFRs, 5 allowed |
| Svelte type-check & lint | `pnpm run check && pnpm run lint` | **PASS** | 0 Svelte/TS errors, Prettier & ESLint clean |
| Status generation check | `scripts/generate-status.sh --check` | **FAIL** | `spec/14-implementation-status.md` stale in dirty working tree |
| Markdown link check | `python3 scripts/check-links.py` | **FAIL** | 2 broken links: deleted `spec/licenses/index.md` referenced by `spec/index.md:29`; absolute path `.../tasks.md:5` in untracked `docs/audits/gpt-6-2-astra-high.md` |
| PostgreSQL integration tests, Playwright E2E, Vitest (`jsdom` resolution), `cargo deny`, mobile builds | — | **Not run (sandbox)** | No live PostgreSQL/Keycloak, no loopback sockets/network, read-only `~/.cargo/advisory-dbs`, and mobile apps require sibling `lily-design-system` checkout |

---

## 3. Critical Findings

### C-1. MLLP Listener Fails Under Authentication and Writes Raw JSON as an HL7 ACK
- **Where:** `patient-administration-system-with-rust/src/main.rs:89-90, 612-644, 688-704`; `src/hl7v2/listener.rs:346-371`; `src/api/rest/user_auth.rs:269-271, 375-396`
- **Investigation:** `main.rs` constructs `app` with `with_user_auth` and `with_rate_limits` applied, then hands `app.clone()` to `MllpServer::new`. `dispatch_frame` builds a synthetic `POST /api/hl7/v2/...` request with no `Authorization` header and dispatches via `router.clone().oneshot(req)`. When `PAS_REQUIRE_AUTH=true` (or `API_TOKEN` is set), `user_auth_middleware` rejects every MLLP frame with HTTP `401` RFC 9457 JSON. `dispatch_frame` never inspects `resp.status()` or `Content-Type` and writes the raw JSON bytes directly onto the MLLP socket as the ACK. Without `ConnectInfo<SocketAddr>`, all MLLP frames also share one anonymous rate-limit/401-lockout bucket.
- **Advice:** Build and pass an internal pre-auth HL7 v2 router to `MllpServer` (relying on MLLP mTLS via `PAS_HL7_TLS_CLIENT_CA_FILE` and setting a trusted `x-user-id: mllp` audit actor), and enforce in `dispatch_frame` that non-2xx or non-HL7 responses return an HL7 `AE` ACK rather than raw body bytes.

### C-2. Duplicate External Event Publishing (Outbox + Direct Post-Commit Publish)
- **Where:** `patient-administration-system-with-rust/src/main.rs:75-82, 190-238, 302`; `src/adt/admission.rs:84-116, 206-222, 300-321, 414-435`; `src/adt/discharge.rs:116-142, 203-224`; `src/adt/movements.rs:82-104, 200-226, 316-337, 473-495`; `src/scheduling/events.rs:22-51`; `src/billing/mod.rs:71-88`; `src/communication/mod.rs:411-431`
- **Investigation:** `main.rs` constructs one external `publisher` chain (`WebhookEventPublisher`, `Hl7v2MllpPublisher`, or `CompositePublisher`) and injects the same `Arc` into both `AppState` (domain services) and `OutboxDispatcher`. Every ADT/scheduling/billing mutation inserts an `outbox_events` row in its transaction and then calls `self.publisher.publish(DomainEvent::new(...))` directly after commit.
- **Impact:** Downstream webhooks and HL7 peers receive every event twice with distinct `X-PAS-Event-Id` UUIDs (defeating idempotency) and inconsistent payloads (e.g., `admission.rs:107-113` omits `person_id` and `bed_id`), bypassing NFR-32 per-aggregate ordering and adding external I/O to HTTP request latency.
- **Advice:** Pass an in-process `InMemoryEventPublisher` to `build_state` in `main.rs` and reserve the external `publisher_chain` exclusively for `OutboxDispatcher`.

### C-3. Incomplete Person/Worker Merge Propagation and Non-Atomic Inbox Deduplication
- **Where:** `patient-administration-system-with-rust/src/api/rest/upstream_proxy/webhooks.rs:67-176, 239-264, 325-347`
- **Investigation:**
  1. `propagate_person_merge` rewrites only 10 tables (`encounters`, `appointments`, `appointment_series`, `referrals`, `waitlist_entries`, `rtt_pathways`, `generated_letters`, `accounts`, `consents`, `coverages`), missing ~29 PAS tables carrying `person_id`/`proxy_person_id` — including `message_optouts` (merged patients lose STOP opt-outs, violating NFR-15), `patient_communication_profiles`, `whatsapp_optins`, `reasonable_adjustments`, `proxy_authorities`, `suspected_conditions`, `interpreter_requests`, `support_flags`, `pifu_episodes`, `standby_entries`, `transport_*`, `identity_proofings`, `work_items`, and `bed_reservations`. `propagate_worker_merge` misses `schedules.owner_id` where `owner_kind = 'practitioner'`.
  2. `record_inbox` commits `INSERT INTO upstream_inbox` outside the merge transaction (`webhooks.rs:239, 262, 325, 345`). Any failure during propagation leaves the event marked processed; retries return `200 {"applied": false, "reason": "duplicate"}` and permanently drop the merge.
- **Advice:** Execute `INSERT INTO upstream_inbox` inside the merge transaction; expand propagation to every table holding `person_id`/`proxy_person_id`/`worker_id` (handling PK/unique conflicts explicitly, e.g. unioning opt-outs); add a schema-introspection test ensuring new tables cannot be forgotten.

### C-4. Default `LoggingTransportClient` Fabricates Confirmed "Booked" Patient Rides
- **Where:** `patient-administration-system-with-rust/src/transport/mod.rs:62-78, 400-418`; `src/api/rest/state.rs:87-90`; `src/main.rs:241-292`
- **Investigation:** `AppState::new` unconditionally wires `LoggingTransportClient`, and `main.rs` never replaces it. `LoggingTransportClient::book` returns `Ok(TransportConfirmation { provider_ref: "stub-...", window_start: start - 90m, window_end: start - 60m })`, causing `TransportService::on_confirmed` to record `status = 'booked'` with synthetic pickup times when no provider was contacted.
- **Advice:** Default `AppState::new` (and `main.rs`) to an `UnconfiguredTransportClient` that returns an error when no provider is configured, so `on_confirmed` keeps the appointment confirmed, marks the booking `failed` (with a fixed non-leaking message), and creates one `transport_failed` staff call task (FR-87).

### C-5. `LogSmsProvider` and `LogMessageSender` Log PII and Plaintext Single-Use Tokens
- **Where:** `patient-administration-system-with-rust/src/communication/sms.rs:82-90`; `src/communication/sender.rs:29-37`
- **Investigation:** Both log-only senders emit `tracing::info!` containing `recipient = %to` (phone/email) and the full rendered `subject` and `body`, which include patient names, appointment details, and plaintext reply/offer URLs (`/r/{token}`, `/o/{token}`), violating NFR-14, NFR-24, and NFR-33.
- **Advice:** Strip recipient addresses, subjects, and message bodies from log output (logging only channel and character/segment length), and refuse `PAS_*_PROVIDER=log` in production-like environments.

### C-6. Keycloak MFA Bypass for `admin`-Only Accounts
- **Where:** `podman/keycloak/pas-realm.json:7-22, 185-218`; `patient-administration-system-ui-with-svelte/src/lib/access.ts:11-14`
- **Investigation:** Keycloak's `browser-mfa` flow requires OTP only when `condUserRole` matches `staff`. Realm roles `patient`, `staff`, and `admin` are non-composite (`admin` does not imply `staff`). However, `access.ts` grants both `isStaff` and `isAdmin` to any principal holding `admin` alone. An administrator created with only the `admin` role signs in with password only and bypasses MFA completely.
- **Advice:** Make `admin` a composite role containing `staff` in `pas-realm.json` (and add a conditional MFA check for `admin` as defence in depth); verify OIDC `amr`/`acr` claims in the UI when enforcing MFA in production.

### C-7. Release Workflow Publishes Attested Images Without Requiring Passing CI (`ci-ok`)
- **Where:** `.github/workflows/release.yml:8-10, 87-184` (contradicts `governance/path-to-production.md:63`)
- **Investigation:** On any `v*.*.*` tag push, `images` depends only on `[verify, deny]` — it does not require `ci-ok` on `github.sha`, does not verify `main` ancestry, does not run tests or `pnpm audit`, and does not even wait for `sbom` before pushing attested GHCR images.
- **Advice:** Require `sbom` before `images`, add a gate checking that `ci-ok` succeeded on `github.sha` and that `github.sha` is an ancestor of `origin/main` for tag builds, and enable GitHub branch/tag protection rulesets.

### C-8. Rust Operator Frontend Has Zero Authentication, Authorization, or Read Auditing
- **Where:** `patient-administration-system-frontend/src/app.rs:87-116` and all controllers (`dashboard.rs`, `patients.rs`, `wards.rs`, `rtt.rs`, `admissions.rs`, `appointments.rs`, `letters.rs`)
- **Investigation:** Every read route (patient PII, bed occupants, RTT pathways, audit log) and write route (`POST /admissions/new`, `/appointments/new`, `/letters/new`) is reachable anonymously with only an unauthenticated double-submit CSRF cookie. Direct PostgreSQL and `person-service` reads bypass the PAS API's read-audit middleware (`FR-190`, `FR-196`).
- **Advice:** Do not deploy `patient-administration-system-frontend` on any reachable network without an authenticating OIDC proxy or built-in auth middleware (`AXA-3`), or retire its PII/write surfaces in favour of the authenticated SvelteKit BFF.

### C-9. Rust Operator Frontend Sends No Credentials or Actor Identity to PAS API / `person-service`
- **Where:** `patient-administration-system-frontend/src/services/pas_api.rs:68-91, 149-172`; `src/services/person_api.rs:79-134`
- **Investigation:** Outbound calls attach only `X-Request-Id` — no `Authorization: Bearer` token and no `X-On-Behalf-Of`. Every write fails with `401` against an authenticated PAS API, or executes with no operator attribution when auth is off.
- **Advice:** Load `PAS_API_TOKEN` / `PAS_API_TOKEN_FILE` (and `PERSON_SERVICE_TOKEN`) and forward authenticated operator identity once `AXA-3` adds sign-in.

---

## 4. High Findings

### H-1. SvelteKit Reminder Template Editor (`PUT /api/letter-templates/{id}`) Always Fails With HTTP 428
- **Where:** `patient-administration-system-ui-with-svelte/src/lib/server/pas.ts:172-176`; `src/routes/admin/reminders/+page.server.ts:28-50`; `patient-administration-system-with-rust/src/api/rest/handlers_letters.rs:142-146`; `tests/e2e/support/pas-mock.ts:912-925`
- **Investigation:** The Rust API requires `If-Match` on `PUT /api/letter-templates/{id}` (OFH-11, FR-195/FR-199), returning `428 Precondition Required` without it. `pas.ts` sends no `If-Match` header, `/admin/reminders` carries no template version in its form, and `pas-mock.ts` never checked `If-Match`, hiding the failure in E2E tests.
- **Advice:** Add `ifMatch` header support to `pas.ts`, include each template's `updated_at` version as a hidden form field on `/admin/reminders`, send `If-Match` on save, distinguish `412` stale-edit errors, and enforce `If-Match` in `pas-mock.ts`.

### H-2. SvelteKit BFF Logs Plaintext Single-Use Reply/Offer Tokens and Patient IDs on API Errors
- **Where:** `patient-administration-system-ui-with-svelte/src/lib/server/pas.ts:76-83`
- **Investigation:** `console.error` logs `path.split("?")[0]` and `env.detail ?? text.slice(0, 200)` on any non-2xx API response. For `/api/reply-links/{token}`, `/api/offer-links/{token}`, `/api/patients/{id}`, and `/api/identity-proofings/{subject}`, this leaks live 64-hex single-use bearer tokens, patient UUIDs, and raw upstream text into server logs.
- **Advice:** Redact dynamic token/ID path segments before logging, log only status + machine-readable problem `code` + `X-Request-Id` (never raw response body text).

### H-3. SvelteKit Displays Appointment Times in Raw UTC on `/my/appointments`, `/appointments`, and `/schedule`
- **Where:** `patient-administration-system-ui-with-svelte/src/lib/views.ts:17-21, 88-92, 106-109`; `src/routes/my/appointments/+page.svelte:52-53`; `src/routes/appointments/+page.svelte:17`; `src/routes/schedule/+page.svelte:8`
- **Investigation:** `dayOf` and `timeOf` slice raw UTC ISO strings (`iso.slice(0, 10)`, `iso.slice(11, 16)`), whereas `/r/[token]` and `/o/[token]` format in clinic time (`Europe/London`). During BST (7 months/year), patients see 10:00 on their reminder link and 09:00 in the patient portal for the same appointment. Other staff pages (`history`, `tolerances`, `wards`, `work`, `enquiry`, `waits`) call `Intl.DateTimeFormat` without a `timeZone`, risking SSR/browser mismatch.
- **Advice:** Format all appointment/operational times in a single configured clinic timezone via `Intl.DateTimeFormat(..., { timeZone })` consistently on server and client.

### H-4. Proxy Impersonation (`proxy_person_id`) and Broad Admin/Audit Authorization Gaps
- **Where:** `patient-administration-system-with-rust/src/api/rest/user_auth.rs:238-266, 319-334`; `src/api/rest/handlers_proxy.rs:192-304`; `src/api/rest/routes/reports_records.rs`
- **Investigation:**
  1. `/api/proxy/*` routes accept `proxy_person_id` from the caller's query/body without checking token identity or requiring `svc=true`, allowing any caller with read/write access to impersonate any proxy.
  2. `administrator_only()` only protects tolerances, `/api/admin/metrics`, and `/api/admin/subscriptions*`. Any `access=write` caller can approve no-show fairness/clinical-safety reviews (`POST /api/noshow/reviews`), move clinics live (`PUT /api/noshow/rollout/{service}`), modify urgent follow-up/virtual-ok policies, overwrite deprivation lookups, and record identity proofings. Any read-only caller can read `/api/admin/outbox/*`, `/api/audit/*` (including raw `old_value`/`new_value`), `/dashboard/*`, and `/api/patients/export.*`.
  3. Per NFR-35, the API still lacks patient-scoped (`person_id`) authorization for direct patient credentials.
- **Advice:** Restrict `/api/proxy/*` to `svc=true` or verified proxy claims; expand `administrator_only()` to cover all `/api/admin/*`, `/api/audit/*`, `/dashboard/*`, `/api/patients/export.*`, and clinical/governance approval routes.

### H-5. Non-Atomic Single-Use Token Consumption in Reply Links and Backfill Offers
- **Where:** `patient-administration-system-with-rust/src/reply_links/mod.rs:354-373, 470-491, 519-560`; `src/backfill/mod.rs:520-579`
- **Investigation:** `ReplyLinks::act_with` commits `consumed_at = now()` before fetching the appointment (`?` on DB error never calls `release()`) and before applying the action; rejected write-backs return `Ok(LinkStatus::Rejected)` and leave the token burned. `BackfillService::accept` uses three separate autocommit statements (`status='accepted'`, `book_from_standby`, `appointment_id=...`), risking a burned offer or inconsistent row on crash.
- **Advice:** Execute token/offer claim (`SELECT ... FOR UPDATE` + `UPDATE`), action/booking, audit, and outbox in a single database transaction.

### H-6. Non-Atomic Carrier Receipt Processing and Non-Transactional Audit Writes (NFR-1 / NFR-25)
- **Where:** `patient-administration-system-with-rust/src/receipts/mod.rs:97-151, 204-225`; `src/transport/mod.rs:189-205, 228-244, 263-274, 402-418, 458-470`; `src/backfill/mod.rs:295-324`; `src/noshow/review.rs:144-160`; `src/noshow/rollout.rs:114-133`
- **Investigation:** `ReceiptService::record` commits `INSERT INTO message_receipts` before `UPDATE generated_letters` and `AuditLogRepository::log_with`. If the update or audit fails, carrier retries hit `ON CONFLICT DO NOTHING` and return `duplicate: true`, leaving bounced letters stuck as `sent` and unaudited. The other cited methods similarly execute state writes and audit inserts outside a transaction.
- **Advice:** Wrap each state change and its `AuditLogRepository::log` call inside `self.db.in_txn(...)`.

### H-7. Read-Audit Bypasses on Patient Records and Paged Lists (FR-190 / FR-196)
- **Where:** `patient-administration-system-with-rust/src/api/rest/read_audit.rs:39-59, 94-100`; `src/api/rest/handlers.rs:73-81`; `src/api/rest/handlers_validation.rs:176`
- **Investigation:** `ok_page()` omits the `PeopleListed` extension that `ok_json_page()` attaches, so `GET /api/validation-campaigns/{id}/items` returns `person_id` rows with zero read auditing. `patient_read_target()` misses `/api/proxy/patients/{id}/...` and single-record endpoints such as `/api/appointments/{id}`, `/api/encounters/{id}`, `/api/admissions/{id}`, `/api/referrals/{id}`, `/api/letters/{id}`, `/api/suspicions/{id}`, and FHIR R4/R5 Appointment/Encounter/Coverage reads.
- **Advice:** Attach `PeopleListed` in `ok_page()`, include `/api/proxy/patients/{id}/...` in `patient_read_target()`, and propagate a `PatientRead(person_id)` extension from single-record patient-owned GET handlers.

### H-8. Analytics Query Budget TOCTOU Race and Small-Cell Suppression Leakage
- **Where:** `patient-administration-system-with-rust/src/analytics/budget.rs:21-56`; `src/analytics/dims.rs:117-143`; `src/analytics/reports.rs:104-113, 181-189`; `src/noshow/fairness.rs:159-164`; `src/noshow/rollout.rs:145-260`
- **Investigation:**
  1. `charge_query` checks `SELECT count(*) FROM audit_log` and inserts the audit row in separate non-transactional queries; concurrent requests bypass the daily query budget.
  2. `suppress()` only adds secondary suppression when `suppressed_count == 1`, while `Report.total` and `RefillReport.total_resolved` always publish exact totals (exposing single-cell totals `< k`, and exposing two small cells whose sum is `2` across two `GROUP BY` rows). `RefillCell` also exposes `refilled = 1` when `resolved >= k`, `FairnessAudit` publishes `overall` when `n < k`, and neither `fairness_audit` nor `evaluation` charges the query budget.
- **Advice:** Serialize `charge_query` per caller inside a transaction with `pg_advisory_xact_lock(hashtextextended($1, 0))`; suppress totals when `< k` or when hidden cells sum below `k` (tracked as proposed `DASH-1`); charge query budget on fairness/evaluation endpoints.

### H-9. Quiet Hours Bypassed on Direct Letter Sends, Swallowed `mark_sent` Error, and Raw Contact Info in Audit
- **Where:** `patient-administration-system-with-rust/src/communication/mod.rs:348-383, 505, 522, 529, 540`
- **Investigation:** `check_may_send()` enforces opt-outs, `letter_only`, and WhatsApp approval, but never checks `PAS_QUIET_HOURS` — direct `POST /api/letters/generate` calls send SMS/WhatsApp/Apple Messages during quiet hours (violating NFR-15). Line 529 swallows `LetterRepository::mark_sent` failures (`Err(_) => persisted`) without logging (violating NFR-21). Lines 505/522/540 store raw phone/email strings in `audit_log.new_value`.
- **Advice:** Enforce `QuietHours::from_env()` on intrusive channels inside `check_may_send()` (or allow explicit opt-in only for urgent non-automated sends if specified), log `mark_sent` errors via `tracing::error!`, and omit raw contact addresses from `audit_log.new_value`.

### H-10. HL7 v2 Patient Collision, Cross-Patient SIU Mutation, and Timezone Offset Stripping
- **Where:** `patient-administration-system-with-rust/src/hl7v2/pid_translation.rs:34-47, 186-198, 290-311`; `src/api/rest/handlers_hl7v2/mod.rs:134-170`; `src/api/rest/handlers_hl7v2/adt_changes.rs:526-568`; `src/api/rest/handlers_hl7v2/scheduling.rs:104-317`
- **Investigation:**
  1. `PID-3` / `MRG-1` matching ignores assigning authority (`PID-3.4`) and identifier type (`PID-3.5`) and picks the first of 20 search hits (multi-board patient collision risk; matches `WPAS-10`).
  2. `SIU^S13`, `S14`, and `S15` resolve `r.person_id` from PID and fetch the appointment by `SCH-2` without checking `existing.person_id == r.person_id`, allowing cross-patient modification/cancellation; `S13` also mutates appointment times without updating/releasing `slot_id` and checks overlap outside the transaction.
  3. `parse_hl7_datetime` strips `+HHMM`/`-HHMM` timezone offsets and treats local times as UTC.
  4. `ADT^A40` merges upstream without calling local `propagate_person_merge`.
- **Advice:** Assert `existing.person_id == r.person_id` in SIU S13/S14/S15 immediately; parse HL7 timezone offsets instead of stripping them; implement issuer-scoped PID-3/MRG matching (`WPAS-10`) and external appointment ID tracking (`WPAS-11`) before connecting any live feed.

### H-11. Billing Integrity Gaps and Checked Arithmetic (`RCA-*`) Non-Compliance
- **Where:** `patient-administration-system-with-rust/src/billing/mod.rs:46-80, 115-268`; `src/db/sql.rs:91`; `domain/src/noshow/model.rs:75-84, 130, 148`; `src/reports/mod.rs:131-167`; `src/main.rs:581`; `src/bin/token_issuer.rs:152`; `load/src/main.rs:248-253, 359`; `Cargo.toml:43-57`; `clippy.toml:9-17`
- **Investigation:**
  - **Billing:** `accounts` lacks a partial unique index for one open account per patient; `post_charge` skips account existence/open/currency checks; `finalize_invoice` allows double-invoicing the same charge IDs and stores unvalidated `charge_ids`; `post_payment` accepts zero/negative payments and payments against `Draft`/`Void`/`Paid` invoices without locking the invoice row.
  - **Checked Arithmetic (`RCA-*`):** Workspace `Cargo.toml` omits several `RCA-ENF-1` lints (`integer_division`, `modulo_arithmetic`, `cast_*`, `allow_attributes`); `clippy.toml` omits `f64::clamp`/`f32::clamp`/`Decimal::from_f64`; `sql.rs:91` silently saturates `u64` to `i64::MAX`; `domain/src/noshow/model.rs` uses `.clamp(...)` on `f64` and can produce `NaN` when `prior_visits == 0.0`; `main.rs:581` silently drops invalid `CORS_ORIGINS` (violating NFR-20 / RCA-IN-4); `carrier_auth.rs:145` and `ladder.rs:119` use `#[allow(clippy::expect_used)]` + `.expect()` in production code; 11 `RCA-ENF-7` hits remain baselined.
- **Advice:** Harden billing invariants with DB constraints and `FOR UPDATE` row locks; fail startup on invalid `CORS_ORIGINS`; guard `prior_visits > 0.0` and `is_finite()` in `noshow::model`; eliminate production `.expect()` and silent saturation in `sql.rs:91`.

### H-12. Backup/Restore Scripts and Documentation Carry Data-Loss and OOM Hazards
- **Where:** `scripts/backup.sh:16-21`; `scripts/restore-test.sh:16-18, 28-33, 39-43`; `operations/backup-and-restore.md:7, 17, 28`
- **Investigation:** `backup.sh` redirects `pg_dump` directly to `$out` (truncating any existing archive to 0 bytes on failure), omits `-U "$user"` on remote dumps, and hardcodes `podman`. `restore-test.sh` and `backup-and-restore.md` omit `--exit-on-error` on `pg_restore`, and `restore-test.sh` runs `md5(string_agg(r::text, ...))` across every table on the live database (OOM / 1 GB field-limit failure on real clinical volume). `backup-and-restore.md` also recommends CLI `PGPASSWORD=` instead of `PGPASSFILE`.
- **Advice:** Write dumps atomically via a temp file + `trap` cleanup + `mv`; add `--exit-on-error` to `pg_restore`; stream row hashes instead of `string_agg`; recommend `PGPASSFILE`.

### H-13. SvelteKit OIDC Session Revocation Gap & Operator Frontend Unbounded Queries / Raw Error Rendering
- **Where:**
  - `patient-administration-system-ui-with-svelte/src/lib/server/oidc-session.ts:207-235`; `src/hooks.server.ts:49-57`
  - `patient-administration-system-frontend/src/controllers/{admissions,appointments,letters,patients}.rs`; `src/models/{rtt,patient,bed}.rs`; `assets/views/dashboard/index.html:14-36`
- **Investigation:**
  - `accessTokenFor` in SvelteKit is dead code (zero production callers); disabled/revoked Keycloak users retain active BFF sessions and stale roles for up to 8 hours while unused refresh tokens remain stored in Redis.
  - The Rust operator frontend interpolates raw `reqwest::Error` and PAS API error strings directly into rendered HTML (`format_err`), violating the no-API-error-leak rule, and executes unbounded `SELECT` + N+1 loops + up to 500 concurrent `person-service` requests on `/rtt` while `/dashboard` polls every 10 s after a redundant `load` trigger.
- **Advice:** Re-validate/refresh OIDC sessions on `accessExpiresAt` expiry in `hooks.server.ts` (or stop storing unused refresh tokens and implement back-channel logout); replace raw operator-frontend errors with fixed safe messages + `tracing::warn!`; bound operator queries and cap `names_for` concurrency with a semaphore.

### H-14. Mobile Apps: NFR-35/NFR-37/NFR-38 Hardening Gaps, Disk Caching, Zero CI, and Unpinned Containers
- **Where:**
  - `patient-administration-system-mobile-app-with-swift/Sources/PASMobileCore/AppointmentSource.swift:49, 75-80`; `App/PASMobile/PASMobileApp.swift`
  - `patient-administration-system-mobile-app-with-kotlin/app/src/test/.../ManifestTest.kt:10-14`; `core/src/main/.../AppointmentSource.kt:53-99`; `app/src/main/res/xml/data_extraction_rules.xml`; `MainActivity.kt`
  - `patient-administration-system-with-rust/Containerfile:16, 44, 56-62`; `patient-administration-system-ui-with-svelte/Containerfile:12-13, 21`
- **Investigation:**
  - Android `ManifestTest` checks raw `src/main/AndroidManifest.xml` (not merged manifest) and lacks `tools:node="remove"` on `INTERNET`; iOS has no automated NFR-35 test.
  - Swift `URLSessionTransport` defaults to `URLSession.shared` (persistent disk cache & cookies, violating NFR-38 once live); both mobile HTTP clients accept cleartext `http://`, and Kotlin's client lacks response size bounds and exception coverage.
  - `data_extraction_rules.xml` only excludes `domain="root"` (omitting `file`, `database`, `sharedpref`, `external`). NFR-37/NFR-38 controls (`FLAG_SECURE`, `isCaptured`, app-switcher blanking, MDM config, tablet column widths) are unbuilt.
  - Mobile apps depend on an unpinned sibling checkout of `lily-design-system` and never run in CI.
  - Production Containerfiles use mutable tags (`rust:1-slim`, `debian:trixie-slim`, `node:26-slim`), install `curl` into runtime, and run `npm install -g pnpm@12.10.1` without checksums.
- **Advice:** Switch Swift transport to `URLSessionConfiguration.ephemeral` (no cache/cookies) and require HTTPS in both mobile clients; exclude all Android backup/transfer domains and add `tools:node="remove"` on `INTERNET`; add a pinned-SHA Lily checkout CI job for Swift/Kotlin; pin all container `FROM` images by `@sha256` digest.

---

## 5. Medium & Low Findings Summary

| ID | Severity | Area | Finding | Location |
|---|---|---|---|---|
| M-1 | Medium | Rust State | `AppState::ladder` is never rewired in `communication_changed()`, leaving it with no `person_client`, `sms_provider`, `portal_base_url`, or channel senders | `patient-administration-system-with-rust/src/api/rest/state.rs:148-151, 215-222` |
| M-2 | Medium | Rust Security | SSRF surface in event subscriptions (`https://` to private/metadata IPs, `http://localhost` allowed unconditionally) | `patient-administration-system-with-rust/src/subscriptions/mod.rs:92-111` |
| M-3 | Medium | Rust Security | Client-forged `X-User-Ip` and `X-User-Agent` trusted verbatim in `audit_log` (unlike `X-User-Id`) | `patient-administration-system-with-rust/src/api/rest/user_auth.rs:407-419`; `upstream_proxy/mod.rs:53-65` |
| M-4 | Medium | Rust Privacy | `transport_bookings.last_error` persists raw upstream error text; `dashboard.rs:260` renders raw Tera errors into HTML | `src/transport/mod.rs:376`; `src/api/dashboard.rs:258-261` |
| M-5 | Medium | Rust Security | Inbound merge webhooks lack replay-window timestamps; `carrier_auth` HMAC does not bind HTTP path | `src/api/rest/upstream_proxy/webhooks.rs:21-34`; `src/api/rest/carrier_auth.rs:119-121` |
| M-6 | Medium | SvelteKit BFF | Custom Redis client (`resp.ts`) leaves unauthenticated socket open if `AUTH`/`SELECT` fails and leaks socket on connect timeout | `patient-administration-system-ui-with-svelte/src/lib/server/resp.ts:140-178` |
| M-7 | Medium | SvelteKit BFF | OIDC edge cases: `OIDC_TX_COOKIE` delete omits `OIDC_COOKIE_OPTIONS`; missing `azp` validation on multi-audience ID tokens; prior session orphaned on re-login; `RedisSessionStore.delete` skips `TOKEN.test(id)`; `endedIdle` consumed on non-document nav | `src/routes/signin/oidc/callback/+server.ts:33,64`; `src/lib/server/oidc.ts:242`; `session-store.ts:168`; `hooks.server.ts:51-76` |
| M-8 | Medium | SvelteKit UI | Client-side locale switching does not update `<html lang>` / `<html dir>` (breaks RTL Arabic until full reload); `app.css` uses physical `left` instead of logical `start` | `src/routes/+layout.svelte:16-17,39-46`; `src/app.css:25,83` |
| M-9 | Medium | SvelteKit UI | `/appointments` silently truncates `adjustmentsFor` and `noshowFor` at 500 appointments (`ids.slice(0, 500)`) — hiding reasonable adjustments on busy clinics | `src/routes/appointments/+page.server.ts:28,33` |
| M-10 | Medium | SvelteKit BFF | `PasError` drops RFC 9457 `code`; `pasFailure` collapses all 4xx into generic 400 | `src/lib/server/pas.ts:21-40`; `src/lib/server/route.ts:41-52` |
| M-11 | Medium | Operator UI | `pas_api.rs` constructs a new `reqwest::Client` per request and parses JSON before checking HTTP status; `csrf.rs` lacks token-shape validation / `__Host-` prefix | `patient-administration-system-frontend/src/services/pas_api.rs:19-24,79`; `src/csrf.rs:26,55-70` |
| M-12 | Medium | Ops / Dev | `just restore-up` binds dev Postgres with `pas_dev_password` to `0.0.0.0` instead of `127.0.0.1`; UI container blindly trusts client `X-Forwarded-Proto` | `justfile:243-244`; `patient-administration-system-ui-with-svelte/Containerfile:32` |
| M-13 | Medium | Governance CI | `scripts/check-hazard-log.py:336` self-test asserts `officers(LOG) == []` (breaks CI once a CSO is named) and ignores UI/mobile files; `scripts/check-nfr-tests.py` counts comments in production `src/` | `scripts/check-hazard-log.py:90-106,336`; `scripts/check-nfr-tests.py:28-29` |
| M-14 | Medium | Mobile / NFR-26 | `Europe/London` and `GB` region hardcoded in Swift/Kotlin & `FR-227`; Android `AccessibilityTest.kt:34` hardcodes English `"Upcoming"`, failing Welsh runs | `AppointmentFormat.{swift,kt}`; `AccessibilityTest.kt:34`; `spec/06-functional-requirements.md:228` |
| M-15 | Medium | Rust Core | God files (800–1,053 LOC in 9 modules) and core UK/Wales assumptions (`DEFAULT_TIME_ZONE = "Europe/London"`, UK postcode check, 18-week RTT) | `src/main.rs`, `src/hl7v2/*`, `domain/src/config/env.rs:17`, `src/analytics/mod.rs:117` |
| L-1 | Low | Rust Hygiene | Dead `src/api/rest/auth.rs` with non-constant-time `==`; duplicate `csv_field` (missing `\t`/`\r` defusal), hex decoders, `LimitQuery`, and duplicate licence test files | `src/api/rest/auth.rs:50`; `src/reports/mod.rs:118`; `src/analytics/dims.rs:102` |
| L-2 | Low | SvelteKit UI | Public `/r/[token]` and `/o/[token]` load `staff.css` instead of `patient.css`; `/r/[token]` ignores `form.optionsZone`; `signout/+server.ts` unconditionally appends `?` | `src/app.html:8`; `src/routes/r/[token]/+page.svelte:22`; `src/routes/signout/+server.ts:23` |
| L-3 | Low | Operator UI | Invalid `<em>` inside `<option>`, missing `<main>` landmark/skip-link, badge contrast < 4.5:1, `eprintln!` logging patient UUIDs | `assets/views/letters/new.html:43`; `layouts/main.html`; `app.css:42-43`; `models/patient.rs:51,81` |
| L-4 | Low | Ops / Hygiene | `lcov.info` (5.4 MB), `.vibe/`, and mobile dirs missing from root `.containerignore`; `.env.*` missing from UI `.containerignore`; `tasks.md` (337 KB) mixes 215 closed items under `## Open`; `scripts/release-notes.sh` regex-matches dots; Dependabot misses `Containerfile`/Gradle/Swift; UI lacks startup refusal for dev `pas_dev_client_secret` in prod | `.containerignore`; `tasks.md`; `scripts/release-notes.sh:9`; `.github/dependabot.yml:34` |
| L-5 | Low | Mobile UX | Swift `Messages.current` cached at launch and uses `!` force-unwraps; Android `MainActivity` loses state on rotation (`remember`) and uses light activity theme | `Messages.swift:24`; `AppointmentFormat.swift:6`; `MainActivity.kt:23`; `AndroidManifest.xml:12` |

---

## 6. Specification, Governance & Documentation Drift

Direct comparison between `spec/`, `governance/`, `operations/`, and code surfaced concrete contradictions that violate the repository's Specification-Driven Development contract:

1. **Broken working-tree doc checks:** `spec/licenses/index.md` is deleted in the working tree while `spec/index.md:29` and `AGENTS.md:27` still link/reference it; `spec/14-implementation-status.md` is stale; untracked `docs/audits/gpt-6-2-astra-high.md` contains an invalid local filesystem link (`.../tasks.md:5`).
2. **`spec/12-compliance.md` contradicts `spec/06`, `spec/07`, and `spec/09`:**
   - Line 8 claims FHIR R5 Appointment/Encounter/Slot/Schedule reads fail validation, whereas `spec/09-api-surface.md:162` states all passed HL7 validator 5.0.0 with 0 errors (`QUAL-39`).
   - Line 10 claims "No hazard log", whereas `governance/clinical-safety.md` has 22 hazards and `spec/hazard/index.md` + CI `check-hazard-log.py` enforce closure rules.
   - Line 14 claims "PECR / consent to message: Not built (NFR-15)", whereas NFR-15 and FR-49..52, FR-120..121, FR-142 are built and tested.
3. **`spec/09-api-surface.md` self-contradiction:** Line 162 claims *"Not built: a Bundle post that succeeds (every entry type is refused today)"*, directly contradicting lines 86–103 of the same file and FR-202/FR-203.
4. **`spec/02-scope.md:25-27`:** Still lists two-way replies, released-slot backfill, and risk scoring as *"Not yet in scope but planned"*, although all three are implemented and tested.
5. **`governance/dpia.md` and `governance/data-flow.md` contain materially false data-inventory statements:** Both claim contact details and demographics are not stored locally, no MFA is required, no score exists, and no opt-out exists — contradicting `patient_communication_profiles`, `person_demographics`, `pas-realm.json`, `noshow`, and `message_optouts`.
6. **`operations/deployment.md:11,23` and `spec/06-functional-requirements.md:206` (FR-205):** Document `DATABASE_URL` for the operator frontend, whereas `patient-administration-system-frontend/src/app.rs:48-50` actually reads `DB_URL` / `DB_URL_FILE`.
7. **`SECURITY.md:140` & `deny.toml:10`:** State *"no advisory is currently accepted"* directly above three ignored `RUSTSEC-2026-*` unmaintained-crate advisories (`chrono*` via `tera 1`).
8. **Other staleness:** `AGENTS.md:88,107` (`DateTime<Utc>` replaced by `jiff::Timestamp`; `REL-1` is done), `spec/mobile-apps/index.md:17` (claims only 2 locales exist; 8 exist), `governance/path-to-production.md:19` (says 21 hazards; 22 exist, and mobile NFR-35/NFR-38 hazards are absent), `operations/runbook.md:7` (inverted `PROTOCOL_HEADER` symptom), `podman/compose.yml:10` (stale Redis comment).

---

## 7. Prioritised Remediation Advice

### Phase 1 — Fix Immediately (Engineering & Safety/Security Blockers)
1. **Decouple MLLP from HTTP bearer auth/rate-limiting** (`C-1`) and reject non-2xx/non-HL7 responses with HL7 `AE`.
2. **Stop dual external event publishing** (`C-2`) by passing `InMemoryEventPublisher` to `AppState` in `main.rs` and reserving external publishers for `OutboxDispatcher`.
3. **Replace default `LoggingTransportClient` with fail-safe `UnconfiguredTransportClient`** (`C-4`) and stop storing raw upstream errors in `transport_bookings.last_error` (`M-4`).
4. **Eliminate PII & token log leakage** (`C-5`, `H-2`): redact `LogSmsProvider`/`LogMessageSender` and SvelteKit `pas.ts` error logs.
5. **Fix SvelteKit `/admin/reminders` `If-Match` 428 failure** (`H-1`) and client-side `<html lang/dir>` RTL switching (`M-8`), plus `resp.ts` socket cleanup (`M-6`) and OIDC cookie/session hygiene (`M-7`).
6. **Close Keycloak `admin`-only MFA bypass** (`C-6`) by making `admin` a composite role including `staff`.
7. **Fix `scripts/backup.sh` truncation bug**, add `--exit-on-error` to `pg_restore`, and bind `just restore-up` to `127.0.0.1` (`H-12`, `M-12`).
8. **Make critical mutations atomic** (`C-3`, `H-5`, `H-6`, `H-8`): merge inbox dedupe inside merge txn; receipt insert + letter update + audit in one txn; transport writes + audit in one txn; serialized analytics budget `charge_query` via advisory lock.
9. **Fix immediate security/audit gaps** (`H-7`, `H-10`, `M-1`, `H-13`): wire `state.ladder` in `communication_changed()`; attach `PeopleListed` in `ok_page()` and `/api/proxy/patients/{id}` in `read_audit.rs`; check `existing.person_id == r.person_id` in SIU S13/S14/S15; strip raw upstream error text from operator-frontend HTML and `dashboard.rs`.
10. **Gate `.github/workflows/release.yml` on `ci-ok` and `sbom`** (`C-7`), harden mobile `URLSessionConfiguration.ephemeral` & Android `data_extraction_rules.xml` (`H-14`), and restore green CI doc/link checks (`H-6` / §6).

### Phase 2 — Required Before Any Synthetic-Data Rehearsal With Partner Systems
1. **Expand `propagate_person_merge` / `propagate_worker_merge`** (`C-3`) across all ~39 `person_id`/`worker_id` tables with a schema-guard test.
2. **Harden API RBAC** (`H-4`): restrict `/api/proxy/*`, `/api/admin/*`, `/api/audit/*`, `/dashboard/*`, `/api/patients/export.*`, and clinical/safety approval endpoints; decide and implement `AXA-3` (sign-in or retirement of `patient-administration-system-frontend`, `C-8`, `C-9`).
3. **Fix SvelteKit UTC appointment time display** (`H-3`) to render in configured clinic timezone across all staff and patient pages, and batch `adjustmentsFor`/`noshowFor` beyond 500 IDs (`M-9`).
4. **Fix HL7 v2 multi-issuer PID-3 matching & external appointment IDs** (`H-10`, `WPAS-10`, `WPAS-11`) and timezone offset parsing before connecting any external PAS/WPAS feed.
5. **Close remaining transactional & analytics gaps**: atomic reply-link & offer-link claim+execute (`H-5`), quiet hours on direct letter sends (`H-9`), small-cell total suppression (`H-8`, `DASH-1`), billing invariants (`H-11`), SSRF IP blocking in subscriptions (`M-2`), and OIDC refresh/revocation (`H-13`).
6. **Pin all container base images by `@sha256`**, add a pinned-SHA Lily CI job for Swift/Kotlin (`H-14`), and rewrite `dpia.md` / `data-flow.md` / `spec/12-compliance.md` to match reality.

### Phase 3 — Human Governance & Sign-Off Gates Before Live Patient Care
1. Appoint a named Clinical Safety Officer and deputy, add mobile/WPAS hazards (`H-23+`), score all hazards, and complete the DCB0129/DCB0160 Clinical Safety Case Report.
2. Obtain DPO sign-off on an accurate DPIA, privacy notice, and retention/legal-hold process (`OFH-3`).
3. Complete external penetration testing, Cyber Essentials, and deploying-organisation DSPT.
4. Obtain fluent human review of Welsh (`cy-001`) and all patient-facing translations, manual WCAG 2.2 AA accessibility audit, and patient/staff usability testing.
5. Establish real carrier contracts/sandboxes, alerting on `GET /api/health` + dead letters, availability SLOs, and off-site encrypted backup/restore drills.
6. Keep mobile apps demo-only (`NFR-35`) until API-level patient-scoped authorization and `NFR-37`/`NFR-38` BYOD/MDM controls are built and verified.

---

## 8. Post-Audit Remediations Applied (2026-11-30)

Following completion of the audit above, the following high-priority fixes were implemented and verified:

| Audit ID | Fix Implemented | Files Changed |
|---|---|---|
| **C-1** | Decoupled MLLP from HTTP bearer auth/rate limiting by passing the pre-auth REST router in `main.rs`; added `x-user-id: mllp` header and enforced HTTP 2xx + HL7-prefix (`MSH\|`/`BHS\|`/`FHS\|`) validation in `dispatch_frame`, returning HL7 `AE` ACKs instead of raw JSON, with unit test `dispatch_frame_turns_non_2xx_or_json_into_an_hl7_ae_ack`. | `patient-administration-system-with-rust/src/main.rs`, `src/hl7v2/listener.rs` |
| **C-2** | Separated in-process service event bus (`InMemoryEventPublisher`) from external outbox publisher chain in `main.rs` so mutations no longer double-publish directly to external webhooks/HL7 peers alongside the outbox dispatcher. | `patient-administration-system-with-rust/src/main.rs` |
| **C-3** | Moved `upstream_inbox` deduplication (`record_inbox_tx`) inside the `apply_person_merge` / `apply_worker_merge` DB transaction so failed merges roll back cleanly and can be retried instead of silently returning `duplicate`. (Full table-list expansion remains in Phase 2.) | `patient-administration-system-with-rust/src/api/rest/upstream_proxy/webhooks.rs` |
| **C-4 & M-4** | Added `UnconfiguredTransportClient` (refusing unconfigured bookings/cancellations rather than fabricating `"booked"` rides) and wired it as the default in `AppState::new`; removed raw upstream error text from `transport_bookings.last_error`; added unit test `the_unconfigured_client_refuses_rather_than_fabricating_a_booking`. | `patient-administration-system-with-rust/src/transport/mod.rs`, `src/api/rest/state.rs` |
| **C-5** | Removed recipient phone/email addresses, subjects, and message bodies (carrying PII and plaintext reply/offer tokens) from `LogSmsProvider` and `LogMessageSender` `tracing::info!` output. | `patient-administration-system-with-rust/src/communication/sms.rs`, `src/communication/sender.rs` |
| **C-6** | Made `admin` a composite realm role containing `staff` in Keycloak `pas-realm.json` so `admin`-only accounts trigger the `browser-mfa` OTP flow. | `podman/keycloak/pas-realm.json` |
| **C-7** | Updated `.github/workflows/release.yml` so `images` depends on `[verify, deny, sbom]` and tag pushes verify `origin/main` ancestry and a successful `ci-ok` check run on the exact tagged commit SHA. | `.github/workflows/release.yml` |
| **H-1** | Added `ifMatch` header support to SvelteKit `pas.ts` (`updateLetterTemplate`), carried `updated_at` in `/admin/reminders` form state, enforced `If-Match` (`428`/`412`) in `tests/e2e/support/pas-mock.ts`, and added unit test coverage. | `patient-administration-system-ui-with-svelte/src/lib/server/pas.ts`, `src/routes/admin/reminders/+page.{svelte,server.ts}`, `tests/e2e/support/pas-mock.ts`, `tests/unit/pas.test.ts` |
| **H-2 & M-10** | Added `redactLogPath()` in `pas.ts` to redact single-use reply/offer tokens, patient IDs, and identity-proofing subjects from error logs; withheld raw non-JSON error bodies; preserved RFC 9457 `code` on `PasError`; added unit tests. | `patient-administration-system-ui-with-svelte/src/lib/server/pas.ts`, `tests/unit/pas.test.ts` |
| **H-6** | Wrapped `ReceiptService::record` (`SELECT ... FOR UPDATE`, `INSERT INTO message_receipts`, `UPDATE generated_letters`, and `AuditLogRepository::log_with`) and all `TransportService` mutations + audit writes in `in_txn(...)`. | `patient-administration-system-with-rust/src/receipts/mod.rs`, `src/transport/mod.rs` |
| **H-7** | Routed `ok_page()` through `ok_json_page()` so `PeopleListed` read auditing applies to paged endpoints; added `/api/proxy/patients/{id}` to `patient_read_target()` with unit test `proxy_patient_reads_are_also_audited`. | `patient-administration-system-with-rust/src/api/rest/handlers.rs`, `src/api/rest/read_audit.rs` |
| **H-8** | Serialized `AnalyticsService::charge_query` count + audit insert inside a transaction guarded by `pg_advisory_xact_lock(hashtextextended(...))` to eliminate concurrent query-budget bypasses. | `patient-administration-system-with-rust/src/analytics/budget.rs` |
| **H-10** | Added `existing.person_id == r.person_id` ownership verification in HL7 v2 `SIU^S13`, `S14`, and `S15` handlers (`schedule_reschedule`, `schedule_modify`, `schedule_cancel`). | `patient-administration-system-with-rust/src/api/rest/handlers_hl7v2/scheduling.rs` |
| **H-11** | Changed `cors_layer` in `main.rs` to return `Result` and fail startup on invalid `CORS_ORIGINS` (NFR-20 / RCA-IN-4) with unit test `cors_layer_refuses_an_invalid_origin`. | `patient-administration-system-with-rust/src/main.rs` |
| **H-12 & M-12** | Hardened `scripts/backup.sh` to write to a temp file in the destination directory with `trap` cleanup, `chmod 600`, atomic `mv`, `-U "$user"`, and `${CONTAINER_CMD:-podman}` (verified empirically not to truncate existing archives on failure); added `--exit-on-error` to `pg_restore` in `scripts/restore-test.sh` and `operations/backup-and-restore.md`; recommended `PGPASSFILE`; bound `just restore-up` to `127.0.0.1`. | `scripts/backup.sh`, `scripts/restore-test.sh`, `operations/backup-and-restore.md`, `justfile` |
| **H-13 & M-4** | Replaced raw upstream `reqwest`/PAS API error strings in operator frontend HTML responses and raw Tera errors in `dashboard.rs` with fixed operator-safe messages and structured `tracing::warn!`/`error!` logging. | `patient-administration-system-frontend/src/controllers/{admissions,appointments,letters,patients}.rs`, `patient-administration-system-with-rust/src/api/dashboard.rs` |
| **H-14** | Switched Swift `URLSessionTransport` default to `URLSessionConfiguration.ephemeral` (no disk cache or cookie store, NFR-38); expanded Android `data_extraction_rules.xml` and `backup_rules.xml` to exclude `root`, `file`, `database`, `sharedpref`, and `external`. | `patient-administration-system-mobile-app-with-swift/Sources/PASMobileCore/AppointmentSource.swift`, `patient-administration-system-mobile-app-with-kotlin/app/src/main/res/xml/{data_extraction_rules,backup_rules}.xml` |
| **M-1, M-6, M-7, M-8, L-4** | Rewired `AppState::ladder` in `communication_changed()`; fixed `resp.ts` socket teardown on `AUTH`/`SELECT`/connect-timeout failures; added `OIDC_COOKIE_OPTIONS` on `OIDC_TX_COOKIE` deletion, prior session cleanup on re-login, `TOKEN.test(id)` on `RedisSessionStore.delete`, and OIDC `azp` claim validation; synced `<html lang>` and `<html dir>` on client-side locale switches in `+layout.svelte`; updated `operations/deployment.md` (`DB_URL`, Keycloak `26.8`) and `.containerignore` (`lcov.info`, `.vibe`, mobile dirs). | `state.rs`, `resp.ts`, `callback/+server.ts`, `session-store.ts`, `oidc.ts`, `oidc.test.ts`, `+layout.svelte`, `operations/deployment.md`, `.containerignore` |

### Wave 2 Remediations Applied (2026-11-30)

| Audit ID | Fix Implemented | Files Changed |
|---|---|---|
| **C-3** | Expanded `apply_person_merge` across all 29 plain `person_id` tables, 5 single-row PK `person_id` tables (`patient_communication_profiles`, `person_demographics`, `transport_eligibility`, `transport_consents`, `whatsapp_optins`), 5 conflict-prone tables (`standby_entries`, `reasonable_adjustments`, `pifu_episodes`, `slot_offers`, `proxy_authorities` including self-proxy revocation), and `message_optouts` (conservative NFR-15 opt-out union on `person:<uuid>`). Expanded `apply_worker_merge` to also rewrite `schedules.owner_id WHERE owner_kind = 'practitioner'`. | `patient-administration-system-with-rust/src/api/rest/upstream_proxy/webhooks.rs` |
| **C-5 & H-6** | Removed raw recipient phone/email PII (`"to": to`) from `audit_log.new_value` on communication send attempts/outcomes (replaced with `{ "channel": label }`) and logged `LetterRepository::mark_sent` failures via `tracing::error!` instead of silently discarding them. | `patient-administration-system-with-rust/src/communication/mod.rs` |
| **H-4** | Expanded `administrator_only()` RBAC to protect `POST /api/noshow/reviews`, `PUT /api/noshow/rollout/*`, `PUT`/`DELETE /api/follow-up-policies/*`, `PUT`/`DELETE /api/virtual-ok-services/*`, `PUT /api/analytics/deprivation-lookup`, `PUT`/`DELETE /api/identity-proofings/*`, `GET /api/audit/*`, and `GET /api/patients/export.*`, with unit tests. | `patient-administration-system-with-rust/src/api/rest/user_auth.rs` |
| **H-10** | Implemented HL7 v2 `+HHMM`/`-HHMM` timezone offset parsing in `parse_hl7_datetime` using checked arithmetic and `jiff::tz::Offset::from_seconds` (instead of stripping offsets as UTC), with unit tests for `+0100`, `-0500`, `+0000`, and malformed offsets. | `patient-administration-system-with-rust/src/hl7v2/pid_translation.rs` |
| **H-11** | Hardened billing invariants: `post_charge` validates account exists, is `Open`, and matches currency; `finalize_invoice` runs inside a transaction rejecting empty, duplicate, cross-account, or already-invoiced `charge_ids`; `post_payment` requires positive amount, locks invoice `FOR UPDATE` (`select_invoice_for_update`), verifies `Finalized`/`PartiallyPaid` status and currency match. | `patient-administration-system-with-rust/src/billing/mod.rs`, `src/db/repositories/billing.rs` |
| **H-11 (No-Show)** | Added `Weights::validate()` on `Weights::from_env()` rejecting non-finite weights, `prior_visits <= 0.0`, negative age weights, and invalid bounds; replaced `.clamp()` on `f64` with explicit finite-guarded bounds (`0.0..=90.0`, `0.01..=0.95` per FR-132), with unit tests. | `patient-administration-system-with-rust/domain/src/noshow/model.rs` |
| **M-8, M-9 & UI** | Chunked `appointments/+page.server.ts` lookups into batches of 500 for `noshowFor` and `adjustmentsFor`; replaced physical CSS left-alignment with logical `inset-inline-start` / `text-align: start` for RTL locales; added patient theme stylesheet to `r/[token]` and `o/[token]` and used `form.optionsZone ?? data.timeZone` on `r/[token]`; fixed `?`/`&` separator in `signout/+server.ts`; aligned `LOCALE_COOKIE` `secure` flag with `isHttps(...)` in `hooks.server.ts`. | `patient-administration-system-ui-with-svelte/src/routes/appointments/+page.server.ts`, `src/app.css`, `src/routes/{r,o}/[token]/+page.svelte`, `src/routes/signout/+server.ts`, `src/hooks.server.ts` |
| **C-8 / Ops UI** | Reused `OnceLock<reqwest::Client>` in `pas_api.rs`, preserved HTTP status on non-JSON upstream errors, routed `generate_letter` through `post_envelope`; bounded `names_for` concurrency with `tokio::sync::Semaphore(8)` and replaced `eprintln!` UUID leaks with `tracing::warn!`; enforced 32-hex CSRF cookie format validation in `csrf::ensure_token` with unit test; removed duplicate initial HTMX poll (`load, `) on dashboard and invalid `<em>` inside `<option>` on `letters/new.html`. | `patient-administration-system-frontend/src/services/pas_api.rs`, `src/models/patient.rs`, `src/csrf.rs`, `assets/views/dashboard/index.html`, `assets/views/letters/new.html` |
| **§5 & §6 (Governance / Spec)** | Made `check-hazard-log.py` `submitted_by == closed_by` check case/whitespace-insensitive and replaced the live-repo `officers(LOG) == []` self-test time-bomb with a synthetic fixture; reconciled `SECURITY.md` with `deny.toml` (documenting the three `tera 1` unmaintained `chrono*` advisories); fixed stale spec/ops drift (`spec/02-scope.md`, `03`, `06` FR-205 `DB_URL`, `09` Bundle contradiction, `12-compliance.md`, `operations/runbook.md` `PROTOCOL_HEADER`, `podman/compose.yml` Redis comment). | `scripts/check-hazard-log.py`, `SECURITY.md`, `deny.toml`, `spec/{02,03,06,09,12}-*.md`, `operations/runbook.md`, `podman/compose.yml` |

### Wave 3 Remediations Applied (2026-11-30)

| Audit ID | Fix Implemented | Files Changed |
|---|---|---|
| **H-3** | Added `PAS_TIMEZONE` configuration (`clinicTimeZone()`, default `Europe/London`) to SvelteKit BFF (`src/env.ts`, `src/lib/server/config.ts`, `src/routes/+layout.server.ts`); updated `dayOf`, `timeOf`, `appointmentEvents`, `appointmentGantt`, and `ganttRange` in `src/lib/views.ts` to format dates and times in the configured clinic IANA timezone via cached `Intl.DateTimeFormat(..., { hourCycle: "h23" })` across `/appointments`, `/schedule`, `/my/appointments`, and `/enquiry`; added DST/midnight unit tests and DST-safe E2E expectation; updated `operations/deployment.md`. | `patient-administration-system-ui-with-svelte/src/{env,lib/server/config,lib/views}.ts`, `src/routes/{+layout.server.ts,appointments/+page.{svelte,server.ts},schedule/+page.{svelte,server.ts},my/appointments/+page.{svelte,server.ts},enquiry/+page.svelte}`, `tests/unit/{config,views}.test.ts`, `tests/e2e/calendar-appointments.spec.ts`, `operations/deployment.md` |
| **H-5** | Made reply-link actions (`ReplyLinks::act_with`, `ReplyLinks::choose`) and backfill slot-offer acceptance (`BackfillService::accept`) single-transaction atomic by exposing `WriteBackService::apply_in_txn`, `RebookService::choose_tx`, and `StandbyService::book_from_standby_tx` and running token/offer claim + domain mutation inside one PostgreSQL transaction (`begin_txn()` -> `commit()`, publishing in-process events only post-commit), eliminating the crash window and manual compensation `release()` paths; also made `BackfillService::accept` and `decline` use `self.now()` consistently. | `patient-administration-system-with-rust/src/{reply_links,backfill,standby,rebooking,writeback}/mod.rs` |
| **H-9 (Clarified)** | Confirmed via `governance/messaging-rules.md` that all automated sends (`reminders`, `ladder`, `backfill`) enforce `PAS_QUIET_HOURS`, while manual staff-initiated `generate_letter` intentionally does not hold back quiet hours ("a person chose to send it") while still enforcing opt-outs. No code change required; documented in audit log. | `governance/messaging-rules.md` (verified) |
| **M-2** | Added `is_blocked_ip()` in `subscriptions/mod.rs` blocking private RFC1918/ULA, link-local / cloud metadata (`169.254.0.0/16`, `fe80::/10`), CGNAT, unspecified, broadcast, multicast, documentation/benchmark ranges, IPv4-mapped IPv6 (`::ffff:*`), and non-explicit loopback addresses both at registration (`check_endpoint`) and after DNS resolution (`tokio::net::lookup_host`) prior to HTTP delivery, with unit tests. | `patient-administration-system-with-rust/src/subscriptions/mod.rs` |

### Wave 4 Remediations Applied (2026-11-30)

| Audit ID | Fix Implemented | Files Changed |
|---|---|---|
| **H-6** | Wrapped remaining non-transactional state + audit writes (`BackfillService::offer_next`, `NoShowService::record_review`, `NoShowService::set_stage`) in `begin_txn()` -> `commit()` so state changes and audit log rows always commit or roll back atomically (NFR-25). | `patient-administration-system-with-rust/src/{backfill/mod.rs,noshow/review.rs,noshow/rollout.rs}` |
| **H-11** | Eliminated the remaining production `#[allow(clippy::expect_used)]` + `.expect()` calls in `carrier_auth::sign` (matching `WebhookEventPublisher::sign`'s fail-safe pattern) and `communication::ladder::default_steps` (constructed directly without a fallible parse). | `patient-administration-system-with-rust/src/{api/rest/carrier_auth.rs,communication/ladder.rs}` |
| **H-14** | Enforced HTTPS in both Swift `HTTPAppointmentSource` and Kotlin `HttpAppointmentSource` / `HttpUrlConnectionTransport` (with unit tests rejecting `http://`), disabled HTTP caching and auto-redirects in Kotlin `HttpUrlConnectionTransport`, added a 2 MiB response body cap, and caught `SecurityException`/`IllegalStateException`/`URISyntaxException` cleanly so no raw exception text leaks. | `patient-administration-system-mobile-app-with-swift/{Sources/PASMobileCore/AppointmentSource.swift,Tests/PASMobileCoreTests/AppointmentsTests.swift}`, `patient-administration-system-mobile-app-with-kotlin/core/src/{main,test}/kotlin/uk/nhs/wales/pas/mobile/core/{AppointmentSource.kt,AppointmentsTest.kt}` |
| **L-1, L-3, L-4** | Hardened `csv_field` formula-injection defusal in `reports/mod.rs` and `analytics/dims.rs` to include `\t` and `\r`; added `<main id="main-content">`, `.skip-link`, and WCAG 2.2 AA (>= 4.5:1) badge text contrast to `patient-administration-system-frontend`; added `.env.*` to SvelteKit `.containerignore`; replaced regex version matching in `scripts/release-notes.sh` with literal `index(...) == 1`. | `patient-administration-system-with-rust/src/{reports/mod.rs,analytics/dims.rs}`, `patient-administration-system-frontend/assets/{views/layouts/main.html,static/css/app.css}`, `patient-administration-system-ui-with-svelte/.containerignore`, `scripts/release-notes.sh` |
| **§6 (Governance)** | Reconciled `governance/dpia.md`, `governance/data-flow.md`, and `governance/path-to-production.md` with the implemented codebase (documenting local communication/equity tables in `personal-data-inventory.csv`, PASETO per-user auth, Keycloak staff/admin MFA, `STOP`/quiet-hours enforcement, gated no-show model, demo-only mobile apps, and 22 open hazards). | `governance/{dpia.md,data-flow.md,path-to-production.md}` |

### Wave 5 Remediations Applied (2026-11-30)

| Audit ID | Fix Implemented | Files Changed |
|---|---|---|
| **H-7** | Added `PatientRead(Uuid)`, `person_in()`, and `redact_path_uuids()` in `read_audit.rs` and attached `PatientRead` from `handlers::ok()` whenever a single-object response carries a valid `person_id` UUID, so `GET`/`HEAD` reads of single patient-owned resources (`/api/appointments/{id}`, `/api/encounters/{id}`, `/api/referrals/{id}`, `/api/letters/{id}`, `/api/suspicions/{id}`, etc.) are automatically read-audited under `entity_type = 'patient'` with redacted route templates (FR-190 / FR-196), with unit tests. | `patient-administration-system-with-rust/src/api/rest/{read_audit.rs,handlers.rs}` |
| **H-8** | Charged the daily analytics query budget (`AnalyticsService::charge_query`) on `GET /api/noshow/fairness-audit` (`noshow-fairness-audit`) and `GET /api/noshow/evaluation` (`noshow-evaluation`) so aggregate fairness/calibration queries cannot bypass the per-caller budget. | `patient-administration-system-with-rust/src/api/rest/handlers_noshow.rs` |
| **H-13 & M-7** | Wired `accessTokenFor` refresh in SvelteKit `hooks.server.ts` when an active OIDC session's access token is within `REFRESH_MARGIN_MS` of expiry, ending the session and clearing `OIDC_COOKIE` if the identity provider rejects refresh (revoked/disabled user); guarded `sessions().endedIdle(cookie)` so non-document background requests no longer consume the one-shot idle-timeout banner flag. | `patient-administration-system-ui-with-svelte/src/{hooks.server.ts,lib/server/oidc-session.ts}` |
| **L-1 & M-14** | Replaced non-constant-time `==` and case-sensitive `Bearer ` parsing in legacy `src/api/rest/auth.rs` with constant-time comparison and case-insensitive scheme matching; replaced hardcoded English `"Upcoming"` in Kotlin `AccessibilityTest.kt` with localized `R.string.mobile_upcoming` so Welsh/multilingual runs pass. | `patient-administration-system-with-rust/src/api/rest/auth.rs`, `patient-administration-system-mobile-app-with-kotlin/app/src/androidTest/kotlin/uk/nhs/wales/pas/mobile/AccessibilityTest.kt` |

### Wave 6 Remediations Applied (2026-11-30)

| Audit ID | Fix Implemented | Files Changed |
|---|---|---|
| **H-4** | Restricted `/api/proxy/*` routes under per-user PASETO authentication (`user_auth.rs`) to trusted service (`svc=true`) or administrator (`access=admin`) credentials so regular users cannot forge arbitrary `proxy_person_id` parameters. | `patient-administration-system-with-rust/src/api/rest/user_auth.rs` |
| **H-10** | Wired `ADT^A40` patient merge handling (`handle_a40`) to invoke local `apply_person_merge` immediately after `client.merge` succeeds so local PAS tables (appointments, opt-outs, suspected conditions, etc.) are rewritten transactionally even without an upstream webhook callback. | `patient-administration-system-with-rust/src/api/rest/{handlers_hl7v2/adt_changes.rs,upstream_proxy/webhooks.rs}` |
| **H-11 (RCA-ENF-2)** | Added `f64::clamp` and `f32::clamp` to `clippy.toml` `disallowed-methods` (`RCA-INT-6`, `RCA-IN-2`) and replaced the sole remaining test `.clamp()` in `chaos_api_test.rs` with explicit finite-guarded bounds. | `clippy.toml`, `patient-administration-system-with-rust/tests/chaos_api_test.rs` |
| **C-9 & H-13** | Added optional `PAS_API_TOKEN_FILE` / `PAS_API_TOKEN` bearer authentication to `patient-administration-system-frontend`'s `pas_api.rs`; bounded `/rtt` `list_active_pathways` to `ORDER BY started_at ASC LIMIT 500` and replaced the N+1 `rtt_clock_events` query loop with a single batched `WHERE pathway_id = ANY($1)` query. | `patient-administration-system-frontend/src/{services/pas_api.rs,models/rtt.rs}` |
| **H-12** | Eliminated `string_agg(r::text, ...)` OOM / 1 GB field-limit hazard in `scripts/restore-test.sh` by streaming per-row MD5s into `sha256sum`/`shasum`; parameterized `podman` calls via `${CONTAINER_CMD:-podman}` across all helpers. | `scripts/restore-test.sh` |
| **L-4** | Added a startup guard in SvelteKit `oidcConfig()` refusing the shipped `pas_dev_client_secret` against any non-local issuer, with unit test coverage. | `patient-administration-system-ui-with-svelte/{src/lib/server/config.ts,tests/unit/config.test.ts}` |

### Wave 7 Remediations Applied (2026-11-30)

| Audit ID | Fix Implemented | Files Changed |
|---|---|---|
| **H-3** | Threaded `timeZone: data.timeZone` into `Intl.DateTimeFormat` across the remaining five SvelteKit staff routes (`/waits`, `/wards`, `/history`, `/work`, `/tolerances`) so SSR and browser rendering always agree on the configured clinic timezone. | `patient-administration-system-ui-with-svelte/src/routes/{waits,wards,history,work,tolerances}/+page.svelte` |
| **H-8** | Hardened `FairnessAudit.overall` in `noshow/fairness.rs` to suppress aggregate `overall` figures when `all.n < k` (previously published whenever `all.n > 0`), preventing small-population outcome leakage. | `patient-administration-system-with-rust/src/noshow/fairness.rs` |
| **H-10** | Moved HL7 v2 `SIU^S13` reschedule row locking (`lock_if_current`), patient ownership verification, terminal-status check, overlap detection, update, audit, and outbox publish into one single PostgreSQL transaction in `handlers_hl7v2/scheduling.rs`, eliminating the overlap TOCTOU race. | `patient-administration-system-with-rust/src/api/rest/handlers_hl7v2/scheduling.rs` |
| **C-9 & H-13** | Added optional `PERSON_SERVICE_TOKEN_FILE` / `PERSON_SERVICE_TOKEN` bearer authentication to operator-frontend `person_api.rs`; bounded `bed::list_available` with `ORDER BY code ASC LIMIT 500`. | `patient-administration-system-frontend/src/{services/person_api.rs,models/bed.rs}` |
| **L-5 & §6** | Made Swift `Messages.current` a dynamic computed property rather than caching `Locale.preferredLanguages` at launch; reconciled `spec/mobile-apps/index.md` (8 language catalogues) and `AGENTS.md` (`jiff::Timestamp`, release wording). | `patient-administration-system-mobile-app-with-swift/Sources/PASMobileCore/Messages.swift`, `spec/mobile-apps/index.md`, `AGENTS.md` |

### Post-Fix Verification Results (Waves 1–7)
- `cargo fmt --all -- --check`: **PASS**
- `cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (0 warnings across all 5 crates)
- `cargo test -p patient-administration-system-domain`: **278/278 PASS**
- `cargo test -p patient-administration-system-frontend --lib`: **30/30 PASS**
- `cargo test -p patient-administration-system --lib` (`user_auth`, `pid_translation`, `communication`, `listener`, `transport`, `read_audit`, `subscriptions`, `reply_links`, `backfill`, `standby`, `rebooking`, `writeback`): **132/132 PASS**
- Rust contract tests (`cap10_support`, `qual8_swallowed_errors`, `qual33_switches_documented`, `qual40_national_assumptions`, `qual52_domain_boundary`, `sec1_security_policy`): **10/10 PASS**
- SvelteKit `pnpm run check && pnpm run lint`: **PASS** (0 errors, 0 warnings)
- SvelteKit Node unit tests (13 test files: `pas`, `oidc`, `session-store`, `resp`, `locales`, `access`, `i18n`, `views`, `config`, `security-headers`, `route-guards`, `error-page-coverage`, `catalogue-coverage`): **193/193 PASS**
- `python3 scripts/check-checked-arithmetic.py`: **PASS** (`0 problem(s); 11 ENF-7 hit(s) held by the baseline`)
- `python3 scripts/check-hazard-log.py --self-test` and `check-hazard-log.py`: **PASS**
- `python3 scripts/check-nfr-tests.py` and `scripts/generate-schema-map.py --check`: **PASS**
- `scripts/backup.sh` failure-preservation check: **PASS** (existing archive preserved byte-for-byte on failed `pg_dump`)
- `python3 scripts/check-links.py`: **0 broken links in `doc/audits/antigravity.md`** (only the 2 pre-existing working-tree issues remain: deleted `spec/licenses/index.md` and untracked `docs/audits/gpt-6-2-astra-high.md`)
- *Not runnable inside the offline sandbox (run locally against live services before pushing):* PostgreSQL DB integration tests (`just rust-db-fresh`), loopback-binding unit/integration tests (`127.0.0.1`), Playwright + Keycloak E2E suite, `cargo deny check`, and Swift/Kotlin mobile test suites.
