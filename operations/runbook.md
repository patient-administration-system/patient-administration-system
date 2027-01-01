# Runbook

| Symptom | Likely cause | Check / action |
|---|---|---|
| `just e2e-wait` reports that Valkey did not answer PING | The browser stack’s Valkey process stopped or is still loading its log | Check `podman logs pas-stack-redis` and its writable volume at `/data`. For a disposable test stack only, `just e2e-down` removes its data and `just e2e-up` recreates it. |
| CI fails to fetch a pinned PostgreSQL or Debian image (OPS-11) | Public ECR throttled a cold cache, or a cache entry failed verification | Check the [cache key and inventory](../governance/container-dependencies.md#reusing-pinned-inputs-ops-11). Retry after the quota clears. On a digest mismatch, investigate the entry and replace the affected cache from the pinned source. Never change a pin to match cached data. |
| Sign-in redirects to "not available" | Keycloak down, or `OIDC_ISSUER` wrong | `curl $OIDC_ISSUER/.well-known/openid-configuration` |
| Sign-in loops or fails with "did not complete" | Redirect URI not registered; clock skew; wrong client secret | Match `OIDC_REDIRECT_URI` (default `<origin>/signin/oidc/callback`) to the client; check the UI log for `oidc sign-in refused: <reason>` |
| Redirect URI shows `http://` behind an HTTPS reverse proxy | Missing `PROTOCOL_HEADER` | Set `PROTOCOL_HEADER=x-forwarded-proto` (the container does) and configure the proxy to overwrite `X-Forwarded-Proto` |
| Signed-in people see "a service is not available" (502), and the UI log says `oidc refresh failed: token_endpoint` | The identity provider does not answer, and their access tokens have run out. Their sessions are kept | Bring the provider back. They go on where they were, with no new sign-in |
| An address loses its use after a write (FND-145) | The original person-service and worker-service 0.6.0 write a null use even for an old address | See [address use](#address-use-in-the-identity-services) before enabling writes. |
| Operator pages say "The patient list cannot be read" | person-service does not answer, or `PERSON_SERVICE_URL` of the operator pages is wrong | Check the service. Do not register patients again |
| Everyone signed out after a UI restart | In-memory sessions | Use Redis for sessions, or accept it |
| Patient sees "not linked to a patient record" (403) | Account has no valid `person_id` | An administrator sets the `person_id` attribute on the Keycloak account |
| `/api/health` says `database: unreadable` | PostgreSQL answers, and the tables cannot be read: a restore or a migration that did not finish, or a permission taken away | Look for `could not be read for health` in the log, then `pas-migrate status` |
| `/api/health` says `database: unreachable` | PostgreSQL down or `DATABASE_URL` wrong | Check the database |
| `/api/health` says `person_service` or `worker_service: unreachable` | That service is down, or its URL is wrong. Letters, patient search and HL7 ADT fail with it, while bed movements and billing carry on | Check the service and `PERSON_SERVICE_URL` / `WORKER_SERVICE_URL`; the server log has the error |
| `/api/health` says `person_service` or `worker_service: not_configured` | The URL is not set. This does not make `status` `degraded` | Set the URL, and set `PAS_REQUIRE_UPSTREAMS=true` so this cannot happen unnoticed again |
| Startup says `PAS_REQUIRE_UPSTREAMS is set and these are missing` | A service URL is missing | Set the URL it names |
| Events not reaching consumers | Publisher failing | `GET /api/admin/outbox/unpublished`, `GET /api/admin/outbox/dead-letters`; replay with `POST /api/admin/outbox/dead-letters/{id}/replay` |
| No reminders sent | Reminders off, no sender enabled, patient has no contact point, outside the lead window | `PAS_REMINDERS_ENABLED=true`; a channel provider set; check `pas::reminders` log lines |
| Same reminder sent twice | Should not happen (a letter is the marker) | Report it; include the appointment id and the `generated_letters` rows |
| A receiver refuses our webhooks or subscription notifications as unsigned or stale | It checks `X-PAS-Signature-V1` (TSC-13) and our clock or theirs is wrong by more than its tolerance (five minutes recommended), or it still checks the old `X-PAS-Signature`, which is no longer sent | Compare both clocks (NTP); point the receiver at the V1 header: `t=<unix seconds>,v1=<hex>`, the HMAC-SHA256 of `<t>.<body>` under the shared secret |
| Worker merge webhook returns 500 | Missing column rename | Apply all migrations (`pas-migrate up`) |
| Startup stops with "the HL7 listener on … would take messages from anyone" | `HL7V2_MLLP_BIND` is not a loopback address and senders are not asked for a certificate. MLLP has no bearer token, so `PAS_REQUIRE_AUTH` does not cover it (NFR-53) | Set `PAS_HL7_TLS_CLIENT_CA_FILE` with the certificate and key, or, where a firewall or a tunnel lets only known senders reach the port, `PAS_HL7_ALLOW_UNVERIFIED_SENDERS=true` |
| Startup says "trusted-caller mode" | No `PAS_PASETO_KEYS_URL` and no `API_TOKEN` | Configure per-user auth and set `PAS_REQUIRE_AUTH=true` |
| Startup says "`PAS_FHIR_BASE_URL` (or `PAS_FHIR_R5_BASE_URL`) is not set" | FHIR links and bulk-export file addresses are built from each request's `Host` header, which the caller writes (NFR-45) | Set both to the addresses callers use (`https://host/fhir/r4`, `https://host/fhir`) |
| Startup says `PAS_FHIR_R4_PROFILE=... must be one of` | Unrecognised FHIR R4 profile name (FR-194, QUAL-40 finding 8) | Set `PAS_FHIR_R4_PROFILE` to `base`, `wales` (default), `uk-core` or `us-core`, or unset it for `wales` |
| A FHIR link or a bulk-export file address names `localhost` | The setting above is unset and the request's `Host` was missing or was more than a name and a port | Set the two settings; check the proxy passes a plain `Host` |
| An audit row has no `user_ip` | The caller was the UI's server or another trusted service that named no address, or the request had no connection (MLLP). A person calling the API directly is recorded with the connection's address; behind a proxy that is the proxy's (NFR-44) | Nothing to fix. Whether the UI should pass each person's address is open question 24 |
| Keep a copy of the audit log the database cannot change, or check one | The audit log is append-only in the database (NFR-46), but its owner can lift that | Every day, with a service token that carries `integration=audit-export` (so a leaked copy can do nothing else; TSC-5): `curl -fsS -H "Authorization: Bearer $TOKEN" "$PAS/api/audit/export" > audit-$(date -u -v-1d +%F).ndjson` (GNU `date`: `-d yesterday`) to write-once storage. To check a day: export `?from=<day>T00:00:00Z&to=<next day>T00:00:00Z` again and compare the last lines' `sha256`; a difference means a row in that day was added, changed or removed (FR-252) |
| An auditor, regulator, reporting body or other party needs anonymous figures only | The `aggregates-only` role sees only the suppressed aggregates (FR-244) | In the UI: give the person the Keycloak realm role `aggregates-only`; they land on the anonymous-figures page (`/inspector`, FR-245) and every other page refuses them, whatever other roles the account has. For direct API use: have the authentication service issue the token with `role=aggregates-only` (for a test, `pas-token-issuer --attr role=aggregates-only`). The realm does not yet ask this role for a one-time code (SEC-4) |
| Rotating the issuer key | Planned | See "Issuing API tokens" in deployment.md: new `kid`, publish both keys, switch, drop the old |
| Every request is 401 after enabling per-user auth | Keys not fetched (log: "could not fetch PASETO keys"), wrong issuer/audience, or an expired token | Check the keys URL is reachable; keys refresh on a timer |
| `cargo test` shows tests "ignored" | DB tests need PostgreSQL | `DATABASE_URL=… cargo test -- --ignored` |

## Address use in the identity services

Before enabling address writes, verify that both identity services keep `addresses[].use_type`. The 24 December 2026 builds of person-service and worker-service 0.6.0 discard it on insert and omit it when reading. A retired address can then appear current. This affects every route that writes these records.

The [address use patch](fnd-145-address-use.patch) targets the root of the separate `main-x-service` repository (checked at `72c58f139`). It includes the two service changes, their SQLx query metadata and regression tests. The existing columns already allow the five address uses. No schema change is needed. Review and deploy the fixes in both services or use releases containing equivalent changes. A missing use on an earlier record cannot be recovered from that record. Confirm the correct address with the person before relying on it.

Run [the identity tests](../spec/11-testing-strategy.md) with **both** live URLs pointing to disposable test instances. They write synthetic data and delete it. The Patient and Practitioner tests must read back a home address, then the same address marked old after an update. The default in-memory clients cannot detect a service that drops the column.

## Referrals lost by an earlier move (once, after upgrading to migration 76)

Appointments moved before a move kept its referral were repaired where the move was recorded (FR-237). Count both outcomes:

```sql
SELECT action, count(*) FROM audit_log WHERE action IN ('referral_restored','referral_not_restored') GROUP BY action;
```

Each `referral_not_restored` row names a moved appointment (`entity_id`) and its referral (`context`). A person should find what replaced it, if anything: until it is linked, a patient's cancel of that replacement is not held for an open suspicion.

## Who to tell

A patient-safety incident follows the deploying organisation's incident process and the Clinical Safety Officer. A suspected vulnerability follows [`../SECURITY.md`](../SECURITY.md). A security or personal-data incident in a deployment: [`incident-response.md`](incident-response.md), a draft.

## Proofing a patient's portal account (DTAC-9)

A patient who signs in to the portal is only an account until staff have checked who they are. Until a staff member records it, every `/my/*` page answers 403, whatever `person_id` the identity provider carries.

1. Check the patient's identity by your organisation's procedure (in person, a video ID check, a postal code).
2. Record it: `PUT /api/identity-proofings/{subject}` with `{"person_id": "<patient>", "method": "in_person", "proofed_by": "<your name>"}`, where `{subject}` is the account's id in the identity provider (Keycloak's user id).
3. To cut an account off (a mistaken link, a safeguarding concern): `DELETE /api/identity-proofings/{subject}?revoked_by=<your name>`. The portal refuses it at once; the history is kept.
4. To see who proofed an account and how: `GET /api/identity-proofings/{subject}`. Each proofing and revocation is also in the patient's audit trail.

## Switching on the no-show probability (CAP-12)

It is off, and the server will not turn it on for you. Read `governance/noshow-model.md` first.

1. Run the audit on real data: `GET /api/noshow/fairness-audit?days=365`. Read it by deprivation quintile and language (the bands come from `PUT /api/analytics/demographics/{person_id}`; until an upstream job fills them every cell reads `unknown`). `unlabelled_share` is the share of the visits with no quintile known at the time: a visit counts under the bands its patient had when it took place, and a refresh that finds the same bands changes nothing (FND-222). With a large share the audit says little about fairness.
2. A named person records their fairness review: `POST /api/noshow/reviews` with `{"kind":"fairness","reviewer":"<name>","outcome":"approved","notes":"<what was looked at and why it is acceptable, 40+ characters>"}`.
3. The clinical safety officer records theirs the same way with `"kind":"clinical_safety"`.
4. Set `PAS_NOSHOW_SCORE=true` and restart. `GET /api/noshow/status` should say `active: true`.
5. To stop: `POST /api/noshow/reviews` with `"outcome":"rejected"` switches it off at once, without a restart.

The medium line (`PAS_NOSHOW_MEDIUM`), the call list size (`PAS_NOSHOW_CALL_CAPACITY`, `PAS_NOSHOW_CALL_HORIZON_DAYS`), the percentage switch (`PAS_NOSHOW_SHOW_PERCENT`, leave off until calibrated) and weights (`PAS_NOSHOW_WEIGHTS`, JSON) are configuration. A change to the weights is a new decision: re-run the audit and review again.

On upgrade, keep percentage display off, inspect `model_version` on the status endpoint and obtain both reviews again. Old approvals lack the weight digest. Unknown keys or age bands stop startup. Repeat calibration after a weight change. A missing approval skips the scheduled pass. Investigate any failed pass in the job status report.

## Unanswered follow-up calls

After upgrading, check the booking queue for `unreached` items. The next sync includes missed appointment follow-ups closed as `no_answer` or `wrong_number` within the past 90 days. Each has the appointment as its subject and is due two working days after the unsuccessful call was recorded. Older entries can already be overdue.

A later inbound text, reply receipt or successful staff call for that patient clears the item on sync. Record the next phone attempt through `POST /api/work-items/{id}/phone-outcome`. Any recorded outcome closes this item. Follow the service's escalation policy if contact is still unsuccessful. The queue does not set a clinical limit on attempts (FR-72, open question 31).

## HL7 v2 posting and delivery

For `SIU^S12`, `SIU^S13` and `SIU^S14`, check the [sender's name order](../patient-administration-system-with-rust/AGENTS/interchange.md#appointment-resources) before using `appointment.clinician_name` in reminders. An `AIP-3 is too long` acknowledgement means the assembled text exceeds 250 characters, including spaces, further given names and suffixes. Correct the source record and use a new message control id for the corrected message. Existing appointments retain their text until an update supplies a replacement.

For `DFT^P03`, read MSA-1 even on HTTP 200. On a validation AE, use the FT1 position in MSA-3 to correct the charge before resending. For example, `FT1[2]-11.1` refers to the second amount. Use one currency throughout. A missing or null FT1-4 uses the posting time. A supplied date must be valid. The PAS checks all lines first and commits the account and charges together. If posting fails after a new person was created, check `person-service` before retrying. Its writes are independent.

For `MFN^M02`, check that the staff number is in `urn:hl7v2:staff:id`. Resolve duplicate results or a search that returns the full 20 rows before retrying. If worker-service failed part way through a file, check the count in MSA-3 against the staff records and resend only unapplied entries. In a bed file (`MFN^M05`), LOC-1.4 must include a facility code when supplied. A refusal rolls back the location file.

`HL7V2_OUTBOUND_PEER` takes a `host:port` for [encounter ADT and appointment SIU messages](../patient-administration-system-with-rust/AGENTS/interchange.md#outbound-mapping). The outbound connection uses plain TCP. The [listener TLS settings](deployment.md) apply only to inbound traffic. Route over a protected network and prevent the receiver from returning events to this PAS. The publisher selects by event type regardless of origin. Charges, merges and master-file changes have no outbound MLLP message.

An AA from the receiver completes delivery. AR puts the event in the dead-letter queue immediately. AE or an unreadable acknowledgement allows retry within the configured budget.

## Recovering interrupted A40 merges

A merge can stop between person-service, which retires one number, and the PAS, which then moves its own rows. `pas_person_merges_unfinished` counts those that have waited more than five minutes, and the alert `PasMergeUnfinished` fires on it. Ask the sender to send the same `ADT^A40` again: the PAS reads the survivor's record, and finishes when its `links` say that it `replaces` the retired person (FR-257, FND-221).

If that is refused with "patient in MRG-1 not found", the survivor does not say so. Leave the pending row in `person_merges_under_way` in place: it holds both ids. Reconcile the two identities with person-service, and ask it for a confirmed replacement or its authenticated merge event before moving PAS records. Deletion and inactivity alone prove no destination.

## Filling the equity bands (the measurement feed)

1. Set `PAS_DEPRIVATION_BANDS` if the local deprivation index is not quintiles (default `5`; valid `2` to `20`, e.g. `10` for deciles). Ask the analyst to build the CSV (`postcode,quintile` or `postcode,band` for one jurisdiction, or `country,postcode,quintile` / `country,postcode,band` when postal codes overlap across countries; 1 = most deprived) from the postcode file and the deprivation index the board is licensed to use. Keep codes as text so leading zeros and hyphens survive. Use the same country codes that `person-service` stores on addresses when scoping by country; do not mix scoped and unscoped rows for the same postcode. Omitting a key on reload leaves its previous mapping in place. After changing the number of bands, load the whole file again: a mapping loaded with another number is not used, and the people it gave a band count as unknown until they are refreshed. See [the data route](../governance/deprivation-data-route.md).
2. `PUT /api/analytics/deprivation-lookup?dataset=<name and year>&loaded_by=<name>` with the CSV as the `text/csv` body. Check `loaded` and `rejected`. Repeated copies of a mapping load once. If two valid quintiles disagree for one postcode, all its rows are rejected and any earlier mapping remains. Resolve conflicts in the source file and reload.
3. Run `POST /api/analytics/demographics/refresh?limit=500` daily (a cron job with the service credential). Check both `updated` and `failed`. Check that person-service retains address use (FND-217). A lost label can make a workplace or old address look unlabelled. A current home postcode takes precedence, even without a street. Conflicting current home codes give an unknown quintile. Successful lookups, including unknowns, wait 90 days. Loading a file does not reset that interval. Failures retain existing bands and retry after 48 hours. Investigate sustained failures at person-service. Apply migration 107 before deploying the new API.
4. A fairness audit or equity split with mostly `unknown` cells is not evidence of fairness.

## Moving the no-show score from shadow to live (one clinic at a time)

`GET /api/noshow/rollout` lists each clinic, its stage and its days in shadow. Read `GET /api/noshow/evaluation` (calibration) and the fairness audit first. Then `PUT /api/noshow/rollout/{service_type}` with `{"stage":"live","changed_by":"<name>","note":"<why this clinic now, 20+ characters>"}`. To go back, send `"stage":"shadow"`. See `governance/noshow-evaluation.md`.

## Analytics query budget

`PAS_ANALYTICS_QUERY_BUDGET` (default 100 a day per caller). Audit rows `analytics_query` show each query's shape; look for the same report with a window shifted a day at a time.

## When a video visit fails

`POST /api/appointments/{id}/video-failed` (from the provider's callback, or by a clinician or the front desk). The appointment becomes a phone consultation and a `video_failed` call task appears on the staff call list.


## Running more than one API replica, and stopping one (QUAL-2)

The timers (outbox dispatcher, reminder ladder or reminders, backfill offers, no-show pass, tolerance check) run in every API process, but each run first takes the job's lease (a row in `job_leases`, held for 15 minutes, renewed every 5 while the run works, and given back when it ends), so two replicas never run the same job at the same moment; the one that does not get the lease skips that tick. A replica that dies mid-run leaves its lease to lapse, so the job waits at most 15 minutes for another replica. A run that finds its lease taken, or that could not renew it for 15 minutes, is stopped ("the job's lease was taken by another run") and counted as failed. A run that panics is logged (`pas::jobs`, "job panicked") and the next tick runs; a run whose work returns an error is logged ("job failed") and counted as failed, and a tick that cannot reach the database ("job not run, no connection") is counted as unavailable. Neither is a success: `pas_job_last_success_timestamp_seconds` does not move, and after three such ticks in a row `GET /api/health` reports the job `failing` (the outbox dispatcher then makes the status `degraded`) until one succeeds. On SIGTERM or Ctrl-C the server stops taking requests and waits up to 30 seconds, for all the jobs that are mid-run together, before it exits; give the container a termination grace period of at least 40 seconds. Not covered: two replicas still run a job one after the other, so a job must be safe to repeat. The ladder and the reminders hold a claim on the appointment (a row in `send_claims`) while they send, so even two runs that meet send one message; a claim left by a crash runs out after 15 minutes. Taking the lease is one short statement, so no connection is held while a job works and a job runs even with `PAS_DB_MAX_CONNECTIONS=1` (audit PA-09); size the pool for your request concurrency plus the jobs that may run at once, as each running job uses a connection only while it queries.

## Configuration is checked when the server starts (QUAL-6)

Every switch and number is listed with its default and bounds in `patient-administration-system-with-rust/domain/src/config/env.rs` (`VARS`). At start-up the server checks every one that is set and refuses to start if any is wrong, naming all of them in one message (`invalid environment: PAS_TOLERANCE_CHECK_MINUTES="abc" must be a whole number between 0 and 10080 (default 60); ...`). Before this change a bad number was replaced by its default without a word. A switch accepts `true`, `false`, `1`, `0`, `yes`, `no`, `on` and `off` in any case; before, most accepted only the exact text `true`, so `TRUE` or `1` left a feature off. A value that is blank means the default. After start-up a value changed in the environment of a running process is not noticed by most settings; restart to apply a change.

## Running a waiting-list validation campaign (NEW-2)

Read [`governance/waiting-list-validation.md`](../governance/waiting-list-validation.md) first. The steps, all through the API and each by a named person:

1. `POST /api/validation-campaigns` (`name`, `started_by`, `service_type`, `min_weeks`, `reply_in_days`, `final_wait_days`, `limit`). It takes the longest waiters of the service and contacts nobody.
2. Ask each patient (phone, text, in person) and record it: `POST .../items/{item}/asked` (`asked_by`, `channel`), then the reply: `POST .../items/{item}/answer` (`answer` is `still_needed`, `no_longer_needed` or `unsure`, `recorded_by`).
3. After the reply date, `GET .../items?next=letter_due` lists patients who have not answered. Post the letter, then record it: `POST .../items/{item}/letter-sent` (`sent_by`).
4. `GET .../items?next=decision_due` lists who can now be decided: those who said they no longer need it, and those who did not answer the letter by its date. `POST .../items/{item}/decision` (`decision` `keep` or `remove`, `decided_by`, `note`). A removal ends the clock with reason `validation_removal`.
5. A removal made in error is undone within 90 days with `POST .../items/{item}/reinstate` (`reinstated_by`).
6. `GET /api/reports/validation-removals` for the figures to publish.

## Watching the server: request ids and metrics (QUAL-16)

- **Request id.** Every response has an `X-Request-Id` header: the one the caller sent (a proxy usually sets it) or one the server made. It is on every log line the request produces (the `http` span), so one failed request can be followed through the logs. Quote it when reporting a problem. Paths in the logs have reply-link tokens and ids replaced by `{id}`. The operator front-end sends the same id on its calls to the PAS API and `person-service`, so its log lines and the API's match. The SvelteKit UI does the same (`src/lib/server/request-id.ts`): the id of the page request is on the response to the browser and on every call that page makes to the API.
- **API dashboard.** With per-user authentication, staff see three panels at `/dashboard`. The recent audit panel and `/dashboard/audit` require administrator access or an authorised trusted service. A 403 on this fragment is expected for a staff account (FR-286).
- **Metrics.** `GET /api/admin/metrics` (administrators only) returns Prometheus text. [`alerts/pas.rules.yml`](alerts/pas.rules.yml) is an example set of Prometheus alerting rules for what follows: a starting point whose thresholds are guesses for you to set, never run against a live service; a test keeps it to metrics the server really emits. The answer is `200` when the database is down: `pas_database_up` is then `0`, what this process counts itself is there, and the gauges read from the database are absent (FND-219). Alert on a failed scrape (`up == 0`), `pas_database_up == 0`, `pas_person_merges_unfinished` above 0, `pas_outbox_oldest_pending_seconds` (events not being published: the outbox job is not running or the publisher is failing), `pas_outbox_dead_letters` above 0 (a person must look: `GET /api/admin/outbox/dead-letters`), `time() - pas_job_last_success_timestamp_seconds{task="ladder"}` much longer than the job's interval (the reminder ladder has stopped), `pas_job_runs_total{outcome="panicked"}` or `{outcome="failed"}` rising, `pas_job_failures_in_a_row` at 3 or more (the job runs but its work does not succeed; `outcome="unavailable"` rising as well means it cannot reach the database), `pas_staff_call_tasks_open` growing without bound (nobody is phoning), `pas_messaging_paused_seconds` longer than an incident should last (someone paused every message to patients and nobody resumed them; `GET /api/admin/messaging/pause` says who and why), `pas_http_requests_total{class="5xx"}` rising, and silence: `time() - pas_hl7_last_received_timestamp_seconds` past what is normal for the hour (no HL7 v2 feed arriving; set a threshold per time band, as a quiet night is normal and a quiet morning is not) and `time() - pas_outbox_last_delivered_timestamp_seconds` past it while events wait. Both are absent until the first message or delivery since the start. `GET /api/health` reports the same as seconds ago, for information only (NFR-34). Counters are since the server started and reset on a restart; with several replicas each reports its own, and `outcome="skipped"` is normal on the ones that did not get the job's lock.

## Rows that do not keep a rule (FND-106)

An upgrade can add a rule to a table: the words a state may take, a named person where one is asked for, or a parent that must exist. New and changed rows keep it at once. Rows stored before it that do not are left as they are, the upgrade goes on, and `pas-migrate up` and `pas-migrate status` print `warning: older rows do not keep a rule: beds: beds_status_chk`.

1. See the rule: `SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conname = 'beds_status_chk';`. Find the rows that break it by asking for its opposite, or, for a rule named `fk_…`, the rows whose parent is missing.
2. A person who knows the service decides what each row should say. Do not guess a name or a parent. Until it is put right, any other change to that row is refused.
3. When none are left, `ALTER TABLE beds VALIDATE CONSTRAINT beds_status_chk;`. The warning goes.

## A database from before sqlx (SQLX-1, SEAORM-1)

Migrations are SQL files under sqlx, recorded in `_sqlx_migrations`. A database migrated by SeaORM, before 2026-11-06, kept its record in `seaql_migrations`, and `pas-migrate` up to AXA-8 carried that record over on first run. That carrying over is gone, and migration 61 drops `seaql_migrations`. No database outside development was migrated by SeaORM (`plan.md` §17). A development database still on SeaORM's record, with no rows in `_sqlx_migrations`, cannot be migrated by this binary: recreate it (`pas-migrate fresh`, which empties it), or first run `pas-migrate up` from a build before SEAORM-1.

## Reusing CI images locally (OPS-11)

Set `PAS_OCI_CACHE` to an absolute directory outside the build context to reuse the same verified inputs with `just restore-up`, `just e2e-up`, `just container` or `just container-independence`. With the variable unset these commands use their usual pinned registry references. Run `python3 scripts/cache-images.py "$PAS_OCI_CACHE" postgres-19 --offline` or substitute `debian-trixie-slim` to verify and load a populated cache without registry access. A missing blob fails this check.

## Marketing-consent policy (`PAS_MARKETING_POLICY`, QUAL-40 #11)

Service messages (appointment reminders, changes and replies) are never gated by this switch. For messages explicitly marked `"purpose": "marketing"`, set `PAS_MARKETING_POLICY` to match the deploying jurisdiction's rule (validated at startup):

- `explicit_opt_in` (default): every channel requires an active, unexpired, unrevoked `Marketing` consent (`FR-121`).
- `prohibited`: all marketing messages are refused (`403`) on every channel, even if a `Marketing` consent exists.
- `electronic_opt_in_postal_allowed`: electronic channels (`Sms`, `WhatsApp`, `AppleMessages`, `Email`, `Portal`) require active `Marketing` consent; addressed postal `Print` does not require prior opt-in.
- `documented_time_bounded_opt_in`: every channel requires an active `Marketing` consent that records both a non-empty `method` and a finite `expiry_date`.
