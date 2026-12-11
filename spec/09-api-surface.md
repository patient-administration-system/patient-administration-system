# 9. API surface

The generated contract is the OpenAPI document served at `/api-docs/openapi.json` with Swagger UI at `/swagger-ui/`, committed as [`openapi.json`](openapi.json). It lists every route and method (353 operations: 319 REST, 34 FHIR), with path parameters and the three response classes. It describes the JSON request body of the 105 REST routes that take a typed one (as a schema with its field types and doc comments) and the credential each route needs: a bearer token (PASETO v4.public) everywhere except `/api/health` (open), `/api/upstream/*` (an HMAC in `x-upstream-signature`) and `/api/write-back/*` (a bearer token or the carrier's signed credential). and the query parameters of the 2 REST routes that take a typed query (name, type and doc comment of each field). It declares the typed `data` of 99 of the 301 REST responses (the appointment, waitlist, RTT, reply-link, letter, letter-template, tolerance, offer-link, history, due-check, adjustment, no-show, referral, admission, facility, validation-campaign and patient-record routes), checked by `tests/qual34_response_types_test.rs`. **It does not yet describe the typed `data` of the other 202 REST responses, the FHIR and proxy routes' bodies (free-form `Value`), `text/plain` for HL7, or examples** (the rest of QUAL-34 in `tasks.md`). The UI's TypeScript types are generated from this document (`pnpm run types`; CI fails on a stale `api-types.ts`). A test fails when a typed JSON body or typed query is added without being described. A test fails when a route is added without being documented and when `openapi.json` is stale (regenerate with `UPDATE_OPENAPI=1 cargo test -p patient-administration-system openapi`). This chapter lists the endpoints this repository's recent work depends on.

| Method and path | Purpose |
|---|---|
| `GET /api/health` | Liveness: the database, `person-service` and `worker-service` (NFR-28) |
| `POST /api/appointments/{id}/cancel`, `/rebook`, `/check-in`, `/complete`, `/no-show`; `PUT /api/appointments/{id}/location`, `/barrier` | `If-Match` required (`428` without, `412` when stale; FR-195, FR-199) |
| `PUT /api/encounters/{id}/status`, `POST /api/encounters/{id}/cancel`; `PUT /api/beds/{id}/status`; `PUT /api/slots/{id}/capacity`, `/ring-fence` | `If-Match` required (FR-195, FR-199) |
| `POST /api/admissions/pre-admit` | Optional `hold_minutes` (1 to 10080); the bed is given back when it lapses (FR-200) |
| `GET /api/beds/{id}/occupancy-events` | What happened to a bed's hold: reserved, cancelled, expired; newest first, paged (FR-200) |
| `GET /api/appointments/{id}`, `/api/waitlist/{id}`, `/api/admissions/{id}`, `/api/encounters/{id}`, `/api/beds/{id}`, `/api/slots/{id}`, `/api/suspicions/{id}` | One record, with its version as `ETag` (FR-199) |
| `POST /api/suspicions/{id}/stop` | `If-Match` required (FR-216) |
| `DELETE /api/waitlist/{id}`, `POST /api/waitlist/{id}/book`, `PUT /api/waitlist/{id}/clinical-priority`, `PUT /api/waitlist/{id}/follow-up-target` | `If-Match` required (FR-195) |
| `POST /api/admissions/{id}/transfer`, `/discharge`, `/cancel-admit`, `/cancel-discharge`, `/cancel-transfer`, `/change-to-outpatient`, `/leave-start`, `/leave-end` | `If-Match` required (FR-195) |
| `GET /api/appointments?from&to&limit&cursor` | Appointments starting in `[from, to)`, at most 366 days, earliest first; signed-cursor paging under NFR-23 (default and maximum 500) |
| `GET /api/patients/{id}/appointments` | One patient's appointments, earliest first |
| `GET /api/patients/{id}/letters?channel=` | One patient's letters, newest first; `channel=portal` is the portal inbox |
| `GET /api/letter-templates`, `GET /api/letter-templates/{id}` | Read templates |
| `PUT /api/letter-templates/{id}` | Edit a template (syntax checked, audited) |
| `POST /api/letters/generate` | Render and send one letter |
| `GET /api/waitlist?service=` | Waitlist for a service |

Authentication: per-user PASETO v4.public tokens verified offline (`PAS_PASETO_KEYS_URL`); or, if that is unset, one shared bearer token; or none in trusted-caller mode. With per-user tokens the audit user id is the verified `sub`, a client `X-User-Id` is discarded, and only a `svc=true` service may add `X-On-Behalf-Of`. With a shared token or in trusted-caller mode the caller is taken at its word: the audit user id is `X-User-Id`, or, when there is none, the person named in `X-On-Behalf-Of` (as the UI's server sends); before 2026-12-11 such a request was recorded with no actor, and the messaging pause (FR-248), which needs one, was refused. Verified by `tests/user_auth_test.rs`. `PAS_REQUIRE_AUTH=true` refuses to start without per-user auth. The UI's server still enforces what a patient may see (NFR-3).

Routes use `{param}` syntax (axum 0.8).

**Versioning.** The API has one path, `/api`. A client asks for a version with the `Accept-Version` request header (for example `Accept-Version: 2`); a request without the header gets the current version. Paths MUST NOT carry a version: there is no `/api/v1`, `/api/v2` and so on. A version the server does not support is refused with 406 and a body naming the versions it does. The server states the version it used in an `API-Version` response header. (NFR-17)


**Concurrent edits** prefer optimistic concurrency (NFR-27): a read of one record returns its version as `ETag`, and a write sends it back as `If-Match`. Missing is `428`, stale is `412`, and neither changes anything. The routes that check a version are in the tables above (FR-199). Every other write route is listed below with the reason it does not (hazard H-15, OFH-10).

| Write routes (197 in `openapi.json`) | Checks a version? | Why not, or what protects it |
|---|---|---|
| 34 routes: appointment cancel, rebook, check-in, complete, no-show, location, barrier; waiting-list remove, book, clinical priority, follow-up target; eight by-id admission movements; encounter status and cancel; bed status; slot capacity and ring-fence; referral close and triage; coverage edit and cancel; letter-template edit; standby remove and book; RTT pause, resume and stop (OFH-12: `GET /api/rtt/{id}` gives the version, and a move the clock does not allow is `409`) | **Yes** (FR-195) | |
| `POST` that **creates** a record: `/api/admissions`, `/api/admissions/pre-admit`, `/api/patients`, `/api/practitioners`, `/api/coverages`, `/api/facilities`, `/api/wards`, `/api/rooms`, `/api/beds`, `/api/accounts`, `/api/charges`, `/api/invoices`, `/api/payments`, `/api/waitlist`, `/api/referrals`, `/api/standby`, `/api/appointment-series`, `/api/session-templates` (and `/versions`), `/api/letter-template-groups`, `/api/letter-templates`, `/api/support-flags`, `/api/print-batches`, `/api/rtt/start`, `/api/validation-campaigns`, `/api/experiments` | No | There is no earlier version to have read. Where two creates can collide the database decides: a bed is locked and must be `Available` (two admissions or two pre-admissions into one bed: one succeeds, the other is `409`; `tests/ofh10_versions_test.rs`), a bed has one open hold (partial unique index), a slot is locked when booked |
| `POST` that **records something that happened** and replaces no earlier value: triage and first contact, task outcomes, answers, `acknowledge`, `handled`, `resolve`, `sent`, `failed`, `generate`, `preview`, receipts, replies, texts, IVR, patient and reply links, offers, `/api/validate/identifier` | No | The row it writes is new (an outcome, a reply, a receipt). Two people recording the same thing leave two rows, not a lost one. A second outcome on a task already closed is refused by the task's own state |
| `POST` that **withdraws** and cannot be made wrong by an old view: `/api/consents/{id}/revoke`, `/api/proxies/{id}/revoke` | No (decision, OFH-11) | A withdrawal is one-way, so a stale screen cannot make it wrong, and refusing one with `412` or `428` would only delay a patient withdrawing consent or a person withdrawing authority. A consent revoke locks the row and returns an already-revoked consent unchanged, so a repeat cannot move the date; a proxy revoke is one `UPDATE … WHERE revoked_at IS NULL`, and a second attempt is `404` (`tests/ofh10_versions_test.rs`) |
| `POST` PIFU **request, review and handle** (`/api/pifu/{id}/request`, `/api/pifu/{id}/review`, `/api/pifu/requests/{id}/handle`) | No (decision, OFH-11) | The episode or request is locked, and its own state refuses a stale act: a second review of a window that has ended finds the window open again (`409`) or the episode closed; a second request returns the one already open; a request is handled once (`WHERE handled_at IS NULL`). Tested with two at once: `tests/ofh10_versions_test.rs` |
| `POST` **validation-campaign item steps** (`asked`, `answer`, `letter-sent`, `decision`, `reinstate`) | No (decision, OFH-11) | Each step moves an item along its own states (`WHERE state IN …`), and the decision and the reinstatement lock the item row first, so a stale step is refused and cannot be applied twice. Two decisions at once make one: `tests/new2_validation_test.rs` |
| `POST` **reasonable-adjustment end and interpreter confirm** (`/api/reasonable-adjustments/{id}/end`, `/api/interpreter-requests/{id}/confirm`) | No (decision, OFH-11) | Each is one `UPDATE … WHERE ended_at IS NULL` or `WHERE status = 'requested'`, so it applies once and a second attempt is `404`. Tested: `tests/new6_adjustments_test.rs`, `tests/new5_interpreter_test.rs` |
| `DELETE /api/admin/subscriptions/{id}`, `POST /api/admin/outbox/dead-letters/{id}/replay`, `POST /api/admin/outbox/dead-letters/{id}/skip` | No (decision, OFH-11) | Each is one-way and takes its row in one statement: ending a subscription is `UPDATE … WHERE status = 'active'`, and a replay takes the dead letter with `DELETE … RETURNING` before it queues the event, so a second end or a second replay at once finds nothing (`404`) and the event is queued once (`tests/ofh11_dead_letter_replay_test.rs`). Creating a subscription makes a new record. An old screen cannot make either wrong, so a version would only refuse an act that is still right. |
| `HL7 v2` (`/api/hl7/v2/*`, 26 routes), `/fhir/*` writes (16), `/api/upstream/*` (2) | No (decision, OFH-10) | The sender has no version to send. They are **accepted as if `If-Match: *`**: the change is applied under the same row lock as a screen's, so two do not interleave, but a stale view is not refused. Refusing them would stop every feed. Not logged separately: the audit row already records the change and its channel |
| `PUT`/`DELETE` of the **name-keyed settings**: tolerance, follow-up policy, virtual-OK service, rollout stage, identity proofing | No (accepted risk, OFH-11; say so to overrule) | They are keyed by a name (a metric, service or subject), not an id, and have no single-record read to carry a version. A follow-up policy and a virtual-OK approval are idempotent upserts: the end state is the same whichever writer lands last. A tolerance records the value it replaced in the audit row; rollout and identity proofing are audited with a named person. They change rarely, by a named approver. Not tested for two at once |
| `POST` **account close** (`/api/accounts/{id}/close`) | No (decision, OFH-11) | The account row is locked and an account already closed is refused with `409`, so a close happens once and publishes one `AccountClosed`. Before OFH-11 a repeat moved `closed_at` and published a second event. Tested with two at once: `tests/ofh10_versions_test.rs` |
| `POST` **appointment-series cancel** (`/api/appointment-series/{id}/cancel`) | No (decision, OFH-11) | Each occurrence is locked and judged by its state at that moment, so only a proposed or booked one is cancelled; one that has arrived, completed or been cancelled in the meantime is left alone. Before OFH-11 it decided from a stale read and could cancel a patient who had just checked in (the test failed on the old code in three runs out of three): `tests/ofh10_versions_test.rs` |
| `POST` **appointment conversion review** (`/api/appointments/{id}/conversion/{decision}`) | No (decision, OFH-11) | The appointment is locked and judged as it is now, and only a conversion pending review of an appointment not yet started can be reviewed. Before OFH-11 it read the appointment unlocked and wrote the whole row back, so a check-in at the same moment was undone (the test failed on the old code three times in three): `tests/ofh10_versions_test.rs` |
| `POST` **slot-release offer** (`/api/slot-releases/{id}/offer`) | No (decision, OFH-11) | It creates an offer; a unique index allows one open offer per release (`ux_slot_offers_open_release`) and one offer per person per release, so the database decides when two arrive together |
| `POST` **session-template approve** | No (decision, OFH-11) | The version row is locked (`FOR UPDATE`) and an approved version is refused (`409`), so it is approved once; the approver must also differ from the proposer |
| `PUT`/`DELETE` of **patients and practitioners** | **No: last writer wins** | This service only proxies them to the person-service and worker-service, which own the record and would have to honour `If-Match` themselves. Open: OFH-11 |

HL7 v2 and FHIR writes that change an appointment's status without going through the routes above (`cancel_with`, for one) take no row lock either.
## Suspected conditions, patient enquiry and the ward overview (WPAS-1 to WPAS-4, spec 20)

| Route | What it does |
|---|---|
| `GET /api/suspicion-profile` | The active profile: its conditions and each one's subtypes, target, cancel rule and booking priority, and the time zone a point of suspicion is a date in (FR-221, FR-223) |
| `POST /api/referrals/{id}/suspicions` | Record a suspected condition on a referral: a condition of the active profile, a subtype where its list allows, the point of suspicion, who suspected it, who recorded it (FR-207, FR-210); raises the referral's waiting entries to the condition's booking priority (FR-220) |
| `GET /api/referrals/{id}/suspicions` | A referral's suspected conditions |
| `GET /api/suspicions?condition&subtype` | The open list, longest wait first, with days waited and target status (FR-212); paged |
| `GET /api/suspicions/{id}` | One suspected condition, with `ETag` |
| `POST /api/suspicions/{id}/stop` | Stop its clock, once: `treatment_started`, `downgraded`, `died`, `withdrawn` or `entered_in_error` (FR-209, FR-216) |
| `POST /api/suspicions/{id}/amend` | Correct an open suspicion's point of suspicion, clinician or subtype, with a reason and `If-Match` (FR-224) |
| `GET /api/suspicions/report?from&to` | Stopped in the period, per profile, condition, subtype and recorded target, with the share within target and the median days (FR-213) |
| `GET /api/patients/{id}/enquiry` | What the PAS holds for a person, read-audited as one access (FR-217) |
| `GET /api/wards/{id}/overview` | Each bed of a ward and who is in it, since when (FR-218) |

Events: `SuspicionRecorded`, `SuspicionStopped` (FR-215) and `SuspicionAmended` (FR-224). A referral from an EPR has source `epr` (FR-222).

## Errors (FR-206)

A refused or failed REST request answers with an RFC 9457 problem, built with `axa-problem`:

```json
{ "type": "about:blank", "title": "Conflict", "status": 409, "detail": "that slot has gone", "code": "CONFLICT" }
```

The media type is `application/problem+json`. `code` is the same machine-readable code the old `error.code` carried, and it is how to tell two refusals of one status apart (`CONFLICT` from `INVALID_STATE_TRANSITION`). `detail` is the old `error.message`. `type` stays `about:blank`, because the project publishes no problem-type pages. A success is unchanged, except that the always-null `error` member is gone.

Not problems: FHIR routes answer `OperationOutcome`, which FHIR requires; HL7 v2 routes answer an ACK; and what axum itself refuses before a handler runs (a body that is not JSON, a wrong content type, an unknown route) keeps axum's plain text.

## Direct Schedule and Slot writes (FR-204)

`POST`, `PUT` and `DELETE` on `/fhir/Schedule` and `/fhir/Slot` write the audit row and the outbox event in the transaction that makes the change, as a Bundle entry does. The events are `ScheduleCreated`, `ScheduleUpdated`, `ScheduleDeleted`, `SlotCreated`, `SlotUpdated` and `SlotDeleted`, and each carries the record as it now stands, or last stood for a delete. A `Slot` naming a `Schedule` that does not exist is a `400`.

## Write Bundles (FR-202, FR-203)

`POST /fhir` takes a `transaction` or `batch` Bundle, with `request.method` `POST` and `request.url` naming the type of each entry.

| Entry | What it does |
|---|---|
| `Schedule`, `Slot` | Creates it |
| `Coverage` | Creates it; `beneficiary`, `status` and `kind` are required, and `insurer.display` unless `kind` is `self-pay` |
| `Appointment` | Books `slot` for `subject`, as `POST /api/slots/{id}/book` does; `status` must be `booked` |
| `Encounter` | Admits `subject` to the bed in `location`, as `POST /api/admissions` does; `status` must be `in-progress` and `class` `IMP` |

| | `transaction` | `batch` |
|---|---|---|
| Failure | All or nothing: an OperationOutcome naming every refused entry, under the status of the first | Each entry alone: its own status and OperationOutcome, HTTP 200 overall |
| Success | `transaction-response`, each entry `201 Created` with a `location`, in the order of the request | `batch-response`, the same |
| `urn:uuid:` reference in `Slot.schedule` or `Appointment.slot` | Resolved to the entry with that `fullUrl`, whatever their order | Refused: a batch's entries may not depend on one another |

A `Patient` or `Practitioner` entry answers `400`: `person-service` and `worker-service` own them, and a write there cannot share this database transaction. Any other resource type, an `Encounter` that is not inpatient, `PUT`, `DELETE` and `ifNoneExist` answer `501`. A slot that is not free or a bed that is not available answers `409`. Each entry is authorized as if it had been posted to `/fhir/{type}`, because the path alone says nothing about what the Bundle holds.

## Triage category interchange (NEW-24)

`GET /fhir/Observation?encounter=Encounter/<id>` returns each triage assessment of an emergency encounter as a FHIR R5 `Observation` (searchset, oldest first). Round trip: `triage::interchange::category_of_observation` reads the category back (unit test for all five).

| PAS category | SNOMED CT concept (UK preferred term) | Manchester level | Wales EDDS Triage Category |
|---|---|---|---|
| `immediate` | 1064891000000107 (Immediate resuscitation level emergency care) | Red, Priority 1 | 01 |
| `very_urgent` | 1064911000000105 (Very urgent level emergency care) | Orange, Priority 2 | 02 |
| `urgent` | 1064901000000108 (Urgent level emergency care) | Yellow, Priority 3 | 03 |
| `standard` | 1077241000000103 (Standard level emergency care) | Green, Priority 4 | 04 |
| `non_urgent` | 1077251000000100 (Non-urgent level emergency care) | Blue, Priority 5 | 05 |

The `Observation` has `status` `final`, `category` `survey`, `code.text` "Urgent and Emergency Care Acuity", `subject` the patient, `encounter`, `effectiveDateTime` the assessment time, `performer.display` the assessor, `method.text` the system and version, and `valueCodeableConcept` with two codings: the SNOMED CT concept and the PAS's own code (`urn:patient-administration-system:triage-category`).

**Sources:** NHS Wales Data Dictionary, [Urgent and Emergency Care Acuity](https://www.datadictionary.wales.nhs.uk/worddocuments/urgentandemergencycareacuity.htm) (the concept ids and the Manchester mapping; valid from 1 August 2024), [Triage Category](https://www.datadictionary.wales.nhs.uk/worddocuments/triagecategory.htm) (codes 01 to 05; 06 "See and Treat" is not a Manchester category and is not mapped) and [Triage Score](https://www.datadictionary.wales.nhs.uk/worddocuments/triagescore.htm). Read 2026-10-23.

**Not verified, so not claimed:**
- The same concept ids in the England ECDS acuity set (no England document that lists them was found).
- A SNOMED CT concept for the Observation's own `code` (it carries text only; the community candidate 713011005 stays unverified).
- **HL7 v2:** no field for a triage category was verified. PV2 visit priority (table 0217) is Emergency, Urgent or Elective, and PV2 acuity (table 0432) describes clinical state at admission (acute, chronic, critical and so on); neither is a triage category, so the PAS does not map one into them. Revisit if a receiving system names a field.

## Audit export and read auditing (NEW-9)

- A successful `GET` of `/api/patients/{id}` or anything under it, or of `/fhir/Patient/{id}`, writes one `read` row to `audit_log` for that patient (user, address and client from the request headers; the route with `{id}` in place of the id, never the query string). A failed read writes nothing; if the row cannot be written the read is refused. A search or batch read (`/api/patients/search`, `/api/patients`, `/fhir/Patient`, `/fhir/Flag`, `/api/reasonable-adjustments/for-appointments`) writes one `read` row of entity type `patient_search` (entity id the nil UUID) with the route, the status, the sorted *names* of the query parameters, never their values, and how many records came back (`returned`, read from the body) (FR-196, OFH-2). So does any other list whose rows carry a `person_id` (the list helpers mark the response, so a new list is covered without being named), and each `/api/patients/export.*` (`returned` is the JSON records or the CSV and TSV lines after the header, counting a quoted line break as a record; null for XML). An empty list, a list that names nobody, and the reports, which are counts, write nothing. Whether a `patient_search` row passes the BALP structural check was not tested.
- `GET /api/audit/actor?user_id` or `?user_ip`, with `from` and `to`: what one account or one address did in a window of at most 31 days (FR-247); the query is audited.
- `GET`, `PUT` and `DELETE /api/admin/messaging/pause`: see whether outgoing messages to patients are paused, pause them all with a `reason`, and resume them (FR-248); administrators only, audited.
- `GET /api/audit/balp?from&to&entity_type&entity_id&limit` returns the audit rows of a window (at most 31 days; at most 500 rows) as a searchset Bundle of FHIR **R4** `AuditEvent`s in the shape of [IHE Basic Audit Log Patterns](https://profiles.ihe.net/ITI/BALP/) (BALP 1.1.4 targets R4; the PAS FHIR endpoint is R5, so this is not in its capability statement). The response is `application/fhir+json; fhirVersion=4.0`, and the export is itself audited (`export_balp`).
- Mapping: a `read` row is action `R`; otherwise a row with only a new value is `C`, with both `U`, with only an old value `D`; a row with neither is `E` and carries no BALP profile. `entity_type` `patient` adds the patient entity and the `Patient*` profile. The client agent (DICOM 110153) is the caller's address and client; the server agent (DICOM 110152) is this system and its `HOSTNAME`; the user agent (`IRCP`) is the audit user id.
- `meta.profile` names a BALP profile only when `audit_export::violations` finds nothing wrong, so a row with no client address, no server `HOSTNAME`, or an action outside create, read, update and delete is exported without the claim. **The check is written from the published profile pages; the FHIR validator has not been run against them.** The two published profile pages disagreed on which DICOM code is the client; the DICOM meaning (110153 Source Role ID, 110152 Destination Role ID) was used. Check against the validator before relying on the claim.

## IHE ITI Scheduling (NEW-10)

The [IHE ITI Scheduling profile](https://profiles.ihe.net/ITI/Scheduling/) (1.0.0) is FHIR R4 and the PAS FHIR endpoint is R5, so its operations are under `/fhir/r4` with their own CapabilityStatement (`GET /fhir/r4/metadata`) and are not in the R5 statement. Read from ITI-115, ITI-116, ITI-117 and the three OperationDefinitions on 2026-10-23.

| Operation | Request | Behaviour |
|---|---|---|
| `$find` (ITI-115) | `POST /fhir/r4/Appointment/$find`, a `Parameters` body; `?_count=` (default 10, at most 50) | Free one-to-one slots in the period (default 14 days, at most 90) for `patient-reference`, earliest first and in no other order (NFR-11), each recorded as a proposal good for an hour. A slot held for someone else, or overlapping the patient's own appointment, is left out. Returns a `searchset` Bundle of `proposed` Appointments. |
| `$hold` (ITI-116) | `POST /fhir/r4/Appointment/$hold` with `appointment-reference` | Keeps the slot for `PAS_HOLD_MINUTES` (default 10). The Appointment comes back `pending`. Anyone else's booking of that slot, through this API or `POST /api/slots/{id}/book`, is refused while the hold runs. No longer available answers 404 with an `OperationOutcome` of severity `fatal` and code `not-found`, as the profile asks. |
| `$book` (ITI-117) | `POST /fhir/r4/Appointment/$book` with `appointment-reference` (and `comment`) | Books the slot with the code behind `POST /api/slots/{id}/book` (owner clash, patient overlap, group-session and interpreter rules; audit and outbox event). The Appointment comes back `booked` with the real appointment id. A hold that has run out does not stop the booking while the slot is still free. |

A proposal is the Appointment's id until it is booked. **Not built, and refused by name rather than ignored:** modify and cancel through `$book` (`appointment-resource`), a patient who does not exist yet (`patient-resource`), group appointments, the specialty, visit-type, organization, reason, referral, timing and insurance filters, ITI-118 (find existing appointments), and paging. Group sessions are not offered by `$find`. The IHE pages publish no example messages for these operations, so the tests use messages written from the OperationDefinitions, not the profile's own examples.

## Event subscriptions (NEW-4)

An administrator registers who is told about changes: `POST /api/admin/subscriptions` with `topic` (`appointment` or `waiting-list`), `endpoint` (`https`, or `http` on localhost; no user name or password) and optionally `secret_env`, the name of an environment variable like `PAS_SUB_SECRET_PARTNER` that holds the signing secret (the secret is never stored). `GET /api/admin/subscriptions` lists them with their counts of pending, delivered and failed notifications; `DELETE /api/admin/subscriptions/{id}` switches one off and drops what it has not yet been sent. All three are administrator-only and audited. `GET /fhir/SubscriptionTopic` and `GET /fhir/Subscription` show the same in FHIR R5 (`channelType` `rest-hook`, `content` `id-only`).

- **Topics:** `appointment` is every outbox event whose type starts `Appointment`; `waiting-list` is every one that starts `Waitlist`. There is no referral topic because referrals publish no outbox event yet (QUAL-35).
- **Delivery:** each new outbox event is copied into one delivery per active subscriber of its topic (events from before the subscription began are not sent), so a change reaches each subscriber once. A failure is retried after 30 seconds, then 1, 2, 4 minutes and so on up to an hour, until `PAS_OUTBOX_MAX_RETRIES` attempts (default 10; 0 for no limit); then the delivery is `failed` and stays visible. A pass sends at most 16 per subscriber, so a subscriber with a backlog or a dead endpoint does not keep the others waiting. All state is in the database, so a restart loses nothing. Receivers should treat `X-PAS-Event-Id` as the idempotency key: a notification is repeated if the receiver's answer is lost.
- **Message:** an R5 `Bundle` of type `subscription-notification`: a `SubscriptionStatus` (`event-notification`, event number, topic) and, for an appointment event, the reference `Appointment/<id>` (`id-only`: no patient data in the message). `X-PAS-Event-Type` carries the event type.
- **Not built:** the handshake and heartbeat notifications, `query-event`, the R4 Backport (NEW-1), `full-resource` content, filters, a referral topic, and a block on endpoints that resolve to private addresses (the administrator who registers one is trusted). An event the global publisher dead-lettered before the subscription pass ran is not delivered.

## Clinic templates, slot types and capacity (NEW-8)

`POST /api/session-templates` (`schedule_id`, `name`, `created_by`) starts a template; `POST /api/session-templates/{id}/versions` proposes the next version (`weekday` 1 to 7, `start_time` in London local time, `slot_minutes` 5 to 240, `effective_from`, `lines` of `{slot_type, slots, ring_fenced}`, `proposed_by`); `POST /api/session-templates/{id}/versions/{version}/approve` (`approved_by`) approves it, and the approver must be a different person from the proposer. `POST /api/session-templates/{id}/generate` (`from`, `to`, `generated_by`; at most 92 days; not before today) makes the slots from the approved version in force on each day (the latest `effective_from` on or before it); repeating it adds none. `GET /api/session-templates?schedule_id=` lists templates with every version. `PUT /api/slots/{id}/ring-fence` holds a free future slot out of automatic offers (first available slot for a referral, rebooking options, IHE `$find`) or lifts the hold; a person can still book it by choosing it. All are audited and name the person.

`GET /api/capacity/report?service_type=&from=&to=&lookback_days=` compares slots by type in a forward window (default 28 days) with required slots per week: referrals received in the look-back (default 84 days) divided by its weeks, divided by one minus the observed non-attendance rate. **It is plain arithmetic, stated in the response, and is not NHS England's core model**: that model's formulas are in a spreadsheet and are not published as text, so sustainable waiting list size, percentile bands over demand and the split of missed appointments into reused and lost slots are not computed. The user guidance only defines the terms: required capacity is what stops the list growing, available capacity is what can be deployed, and the sustainable list size is the size that keeps patients seen in good time (<https://www.england.nhs.uk/wp-content/uploads/2018/11/demand-capacity-core-model-user-guidance.pdf>).

## Checking the R4 routes with the HL7 validator

`scripts/validate-fhir.sh` writes real responses (`tests/fhir_samples_dump_test.rs`: a BALP event for each action, and `$find`, `$hold`, `$book` and `/fhir/r4/metadata`) and runs the official HL7 FHIR validator over them (pinned to release 6.10.4 and its SHA-256; it fetches `ihe.iti.balp` and `ihe.iti.scheduling` from the FHIR package registry). BALP events are checked against their `Patient*` profile and the three Bundles against `ihe-sched-avail-bundle`. CI runs it as the `fhir-validation` job. It shows the responses conform to those profiles; it does not show they are clinically right. The Wales reads of NEW-1 are checked too: `GET /fhir/r4/Appointment/{id}`, `/Encounter/{id}` and `/ServiceRequest/{id}` against `DataStandardsWales-Appointment`, `-Encounter` and `-ServiceRequest` from `fhir.r4.wales#2.4.0` (on UK Core STU2 2.0.1). They are reads only; the waiting-list entry, the clinic-code extension and `Appointment.basedOn` are not built. **The R5 routes (QUAL-39, 2026-10-29):** the HL7 validator (base FHIR 5.0.0, no implementation guide) passes with 0 errors on `GET /fhir/metadata`; `GET /fhir/{Appointment,Encounter,Slot,Schedule,Location,Coverage,Patient,Practitioner}/{id}`; the `searchset` Bundles of `GET /fhir/Flag?patient=` and `GET /fhir/Observation?encounter=`; and the OperationOutcome of a read of nothing and of a refused Bundle post. The mappings are in `api/fhir/r5.rs`; the replies carry `Content-Type: application/fhir+json; fhirVersion=5.0`; `scripts/validate-fhir.sh` fails on any of them that does not validate. Patient and Practitioner are mapped from the upstream's open `data` map (`name`, `gender`, `birth_date`, `identifiers`, `telecom`, `addresses`, `active`) without assuming a name order or a national identifier or address form (NFR-26); other upstream fields are not carried. A `searchset` entry's `fullUrl` and the `self` link use `PAS_FHIR_R5_BASE_URL`, else the request's `Host`. **Not built for the R5 validator sample set yet:** validating a succeeding `POST /fhir` write Bundle (covered by `tests/fhir_bundle_write_test.rs`, FR-202 and FR-203), the Patient and Practitioner search and write routes, Slot and Appointment `serviceType`, `Appointment.basedOn`, and R5 against a national profile.
