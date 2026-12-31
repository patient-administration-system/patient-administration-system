# Interchange formats

> **Historical (v0.2).** Since v0.44.0 patient demographics live in `person-service`; this crate no longer contains the `PatientRow` projection or the HL7 encoders named below, and `/api/patients/export.*` and `/api/patients/import` proxy upstream (`src/api/rest/upstream_proxy.rs`). The wire formats described here are kept as the contract the upstream service implements. The file paths in backticks are the removed v0.2 locations, not live links.

v0.2 adds bulk JSON / XML / TSV import and export for patient demographic data, on top of the existing JSON-over-HTTP and FHIR R5 surfaces. This document describes the wire shape, the lossy projection, the REST endpoints, and the FHIR R5 collection `Bundle` extension.

## PatientRow — the common projection

Every v0.2 interchange format serializes the same flat row, defined in `src/interchange/mod.rs` as `PatientRow`. Field order is fixed (it's part of the TSV contract):

| Field          | Type           | Source                                                           |
|----------------|----------------|------------------------------------------------------------------|
| `id`           | UUID string    | `Patient.id`                                                     |
| `mrn`          | string         | First `Identifier` with `IdentifierType::MRN`, else empty        |
| `family_name`  | string         | `Patient.name.family`                                            |
| `given_names`  | string         | `Patient.name.given.join(" ")` (space-joined)                    |
| `gender`       | string         | `male` / `female` / `other` / `unknown`                          |
| `birth_date`   | string         | `YYYY-MM-DD`, empty if absent                                    |
| `phone`        | string         | First `ContactPoint` with `system=Phone`                         |
| `email`        | string         | First `ContactPoint` with `system=Email`                         |
| `line1`        | string         | First `Address.line1`                                            |
| `city`         | string         | First `Address.city`                                             |
| `postal_code`  | string         | First `Address.postal_code`                                      |
| `country`      | string         | First `Address.country`                                          |
| `active`       | boolean        | `Patient.active`                                                 |

### Lossy fields

`PatientRow` is intentionally narrow. The following do **not** survive a round-trip through a `PatientRow`:

- Additional names (`Patient.additional_names`).
- Deceased status and timestamp.
- Emergency contacts.
- Marital status.
- MPI id (re-resolution would have to happen out of band).
- More than one identifier (only the first MRN).
- Address line 2, state.
- Telecom values beyond the first phone and first email.

For higher-fidelity exchange use the FHIR R5 endpoints (`GET /fhir/Patient/:id`) or the native PAS JSON shape (`GET /api/patients/:id/export`).

## Formats

### JSON

Top-level JSON array of `PatientRow`. Endpoint emits a compact array; the example in `examples/patients.json` is pretty-printed for readability.

- `interchange::json::patients_to_json_pretty(&rows) -> Result<String>`
- `interchange::json::patients_to_json_compact(&rows) -> Result<String>`
- `interchange::json::patients_from_json(&str) -> Result<Vec<PatientRow>>`

### XML

`<patients><patient>…</patient></patients>` document, one child element per `PatientRow` field. The XML declaration `<?xml version="1.0" encoding="UTF-8"?>` is emitted on the export side. The reader is tolerant of whitespace between elements.

- `interchange::xml::patients_to_xml(&rows) -> Result<String>`
- `interchange::xml::patients_from_xml(&str) -> Result<Vec<PatientRow>>`

### TSV

Tab-separated values with a fixed header row. Tabs are chosen over commas because address lines frequently contain commas; tabs almost never appear in demographic strings and therefore don't need quoting. The `csv` crate is used under the hood with `delimiter(b'\t')`.

- `interchange::tsv::patients_to_tsv(&rows) -> Result<String>`
- `interchange::tsv::patients_from_tsv(&str) -> Result<Vec<PatientRow>>`

### CSV

Comma-separated values, RFC-4180-style. Same row shape as TSV but with `,` as the delimiter and standard CSV quoting (fields containing commas, quotes, or newlines get double-quoted). Useful when the consumer can only accept CSV. Prefer TSV when free-text fields may contain commas — quoting overhead disappears.

- `interchange::csv::patients_to_csv(&rows) -> Result<String>`
- `interchange::csv::patients_from_csv(&str) -> Result<Vec<PatientRow>>`

## REST endpoints

| Method | Path                            | Body / response                                             |
|--------|---------------------------------|-------------------------------------------------------------|
| GET    | `/api/patients/export.json`     | `ApiResponse<[PatientRow]>` (JSON array)                    |
| GET    | `/api/patients/export.xml`      | XML document, `Content-Type: application/xml`               |
| GET    | `/api/patients/export.tsv`      | TSV, `Content-Type: text/tab-separated-values`              |
| GET    | `/api/patients/export.csv`      | CSV, `Content-Type: text/csv`                               |
| POST   | `/api/patients/import`          | Format picked from `Content-Type` header (see below)        |

`POST /api/patients/import` content-type sniffing:

- `application/xml` or `text/xml` → XML
- `text/tab-separated-values` or `text/tsv` → TSV
- `text/csv` → CSV
- anything else (including `application/json`) → JSON

The import is **idempotent**: rows whose `id` already exists are skipped, not overwritten. The response is:

```json
{ "success": true, "data": { "inserted": 2, "skipped": 1, "failed": 0 } }
```

Export is capped at 10,000 active patients. If you have more, page via the FHIR `Bundle` endpoint (`GET /fhir/Patient?_count=N`) or the native `GET /api/patients?limit=N`.

## FHIR R5 expansion

v0.2 also widens the FHIR R5 read surface:

| Method | Path                          | Returns                              |
|--------|-------------------------------|--------------------------------------|
| GET    | `/fhir/Patient?_count=N`      | Collection `Bundle` of patients      |
| GET    | `/fhir/Practitioner/{id}`     | FHIR `Practitioner` resource         |
| GET    | `/fhir/Schedule/{id}`         | FHIR `Schedule` resource             |
| GET    | `/fhir/Slot/{id}`             | FHIR `Slot` resource                 |
| GET    | `/fhir/Location/{id}`         | FHIR `Location` (PAS `Bed`)          |
| POST   | `/fhir`                       | Bundle; writes nothing yet (below)   |

The read Bundle is a **collection** Bundle (`type: collection`). `POST /fhir` writes `transaction` and `batch` Bundles (FR-202, FR-203): `Schedule`, `Slot` and `Coverage` are created; `Appointment` books through `book_tx` and `Encounter` admits through `admit_tx`, so a Bundle meets the rules of the REST routes. `transaction` is all or nothing, with `urn:uuid:` references resolved inside the Bundle, and `batch` answers each entry alone with HTTP 200. Each write has its audit row and outbox event in its transaction. `Patient` and `Practitioner` entries are refused with `400`, because `person-service` and `worker-service` own them; any other resource type, a non-inpatient `Encounter`, a `PUT` or `DELETE` entry, and `ifNoneExist` answer `501`.

Errors continue to return FHIR `OperationOutcome` JSON with the same status mapping as v0.1.

## Import semantics

The import path runs these steps per row:

1. Parse the row into a `PatientRow` (validation errors → 400).
2. Project it to a `Patient` via `PatientRow::to_patient()`.
3. If the `id` already exists, increment `skipped` and continue.
4. Otherwise `INSERT` the row.
5. Any database error → `failed += 1`.

There is no audit-log entry written for import (rows are created with a fresh `created_at`/`updated_at` but without going through the standard patient handler). If you need an audit trail, ingest one row at a time via `POST /api/patients` instead — slower, but every insert is audited.

## HL7 v2

The [route table](../src/hl7v2/routing.rs) lists all 27 accepted message and trigger pairs. HTTP, batch and MLLP share those handlers for ADT, DFT, MFN and SIU. Use the standard delimiters (`|^~\&`). A message sent to the wrong handler is refused before any change.

The [API contract](../../spec/09-api-surface.md) covers patient matching and charges. PID-3 and MRG-1 identify a person by number and assigning authority. A conflicting birth date or an ambiguous match gives AE (FR-257).

### Endpoints

| Method | Path                       | Purpose                                                                 |
|--------|----------------------------|-------------------------------------------------------------------------|
| POST   | `/api/hl7/v2/parse`            | Return an ACK without applying the message. |
| POST   | `/api/hl7/v2/batch`            | Dispatch up to 1000 messages independently. Return each ACK in a batch envelope. |
| POST   | `/api/hl7/v2/patient`          | ADT^A28 matches or creates a patient in `person-service`. |
| POST   | `/api/hl7/v2/update`           | ADT^A08 updates the supplied demographics in `person-service`. |
| POST   | `/api/hl7/v2/update-person`    | ADT^A31: the same change as A08. |
| POST   | `/api/hl7/v2/admit`            | ADT^A01 matches or creates a patient and admits them to the bed in PV1-3.3 at PV1-44, else EVN-6, else now (FR-281). |
| POST   | `/api/hl7/v2/transfer`         | ADT^A02: find open admission by MRN (PID-3.1), transfer to PV1-3.3 bed, at EVN-6, else now. |
| POST   | `/api/hl7/v2/discharge`        | ADT^A03: find open admission by MRN and discharge, at PV1-45, else EVN-6, else now. |
| POST   | `/api/hl7/v2/cancel-admit`     | ADT^A11: cancel the currently-open admission — bed → Cleaning, encounter → Cancelled. (*v0.4*) |
| POST   | `/api/hl7/v2/cancel-discharge` | ADT^A13: reinstate the most-recently-discharged admission to its original bed, or an outpatient's visit with no bed. (*v0.4*) |
| POST   | `/api/hl7/v2/merge`            | ADT^A40 resolves the source in MRG-1 before creating a survivor identified by PID. |
| POST   | `/api/hl7/v2/dft`              | DFT^P03 checks every FT1 charge before creating a patient. All charges must share one currency. The account and charges commit together (FR-272). |
| POST   | `/api/hl7/v2/mfn-staff`        | MFN^M02 checks all MFE and STF pairs and matches staff numbers in `urn:hl7v2:staff:id`. It then applies MAD, MUP or MDL in order in `worker-service`. An upstream failure can leave earlier changes in place. The ACK reports how many succeeded. |
| POST   | `/api/hl7/v2/mfn-location`     | MFN^M05 applies MFE and LOC pairs in one transaction. LOC-1 gives `ward^room^bed^facility` and LOC-2 the bed name. MAD requires a room. MDL waits for an occupied bed to empty before taking it out of service. |
| POST   | `/api/hl7/v2/schedule-book`        | SIU^S12: book appointment from SCH + PID (start in SCH-11, duration in SCH-9 and SCH-10, else to the end in SCH-11, rounded up once including fractional seconds; 30 minutes when the message says neither). AA carries the assigned filler uuid in MSA-3. (*v0.16*) |
| POST   | `/api/hl7/v2/schedule-reschedule`  | SIU^S13 changes the time of an appointment found by SCH-1 or SCH-2. A terminal visit gives AE. An overlap on a visit booked by the sender is kept for staff review (FR-279). |
| POST   | `/api/hl7/v2/schedule-modify`      | SIU^S14: update `Appointment.reason` from SCH-7 (the text of its code, FR-280). SCH-11 ignored — use S13 for time changes. (*v0.17*) |
| POST   | `/api/hl7/v2/schedule-cancel`      | SIU^S15: cancel appointment by the sender's id in SCH-1 or filler uuid in SCH-2. AE if unknown, AE if already terminal. (*v0.16*) |
| POST   | `/api/hl7/v2/schedule-delete`      | SIU^S17: cancel an appointment its owner deleted; found as S15. |
| POST   | `/api/hl7/v2/schedule-no-show`     | SIU^S26: record an appointment as missed; found as S15. |

### Appointment resources

For S12, S13 and S14 the PAS reads the first AIL and AIP whose action is not `D`. AIL-3.9 supplies the location description, with room, point of care and building as a fallback. For the clinician it takes the first repetition of AIP-3 (FR-279).

| AIP-3.18 | Order of the XCN components for display |
|---|---|
| `F` | Prefix (6), family (2), given (3), further given (4), suffix (5) |
| `G`, omitted or unrecognised | Prefix (6), given (3), further given (4), family (2), suffix (5) |

Empty and explicit null components are skipped. When components 2 to 4 are all empty, use the sender's identifier (1) alone. If the identifier is also missing, leave the clinician unchanged. A location or clinician label over 250 characters gives `AE`. The appointment keeps the assembled text independently of `worker_id`.

### PID segment → Patient mapping

| Field   | Source                                | PAS field                                       |
|---------|---------------------------------------|-------------------------------------------------|
| PID-3   | `value^^^facility&oid^MR`             | `identifiers[0]` (MRN), `assigner = facility`, `system = urn:oid:<oid>` |
| PID-5   | `family^given^middle^suffix^prefix`   | `name` (Official); a repetition of type `D`, or XPN-15, is the `usual` name in `additional_names` (FR-283) |
| PID-7   | `YYYYMMDD`                            | `birth_date`                                    |
| PID-8   | `M` / `F` / `O` / `U`                 | `gender`                                        |
| PID-11  | `line1^line2^city^state^postal^country` | `addresses[0]` (Home)                         |
| PID-13  | one text, or `^PRN^PH^^country^area^local` | `telecom[]` phone: the home number, else a mobile or work number with its `use` (FR-280) |

### ACK codes

Read MSA-1 even on HTTP 200. AA means accepted, AE means an application refusal and AR means a parse rejection. MSA-3 gives the reason. An HTTP error before the handler runs can instead return a problem response.

### PV1 segment → Admission (ADT^A01)

The `/api/hl7/v2/admit` endpoint reads:

- `PV1-2` (patient class): expected to be `I` for inpatient. Not currently enforced.
- `PV1-3` (assigned patient location), parsed as `point_of_care^room^bed^facility^…`.
- `PV1-3.3` (bed sub-component): the **bed code** the PAS uses to look up the destination bed via [`BedRepository::find_by_code`]. The bed must already exist (the PAS does not auto-create wards or beds from inbound ADT) and must be `Available`.

The PAS matches or creates the person via `person-service`. Admission opens an inpatient encounter, occupies the bed and records its assignment, audit and `EncounterAdmitted` outbox event.

### MLLP framing (optional TCP listener)

Real hospital networks transport HL7 v2 over MLLP — a tiny envelope around the pipe-delimited message:

```text
<SB><payload><EB><CR>
SB = 0x0B  (vertical tab)
EB = 0x1C  (file separator)
CR = 0x0D
```

The PAS exposes this transport as an opt-in TCP listener:

- Set `HL7V2_MLLP_BIND=127.0.0.1:2575` (or any `host:port`) in the environment. On an address other than loopback the server starts only when it verifies senders, with `PAS_HL7_TLS_CLIENT_CA_FILE`, or `PAS_HL7_ALLOW_UNVERIFIED_SENDERS=true` says the network does (NFR-53).
- The binary spawns a [`tokio::net::TcpListener`] alongside the HTTP server.
- Each accepted connection reads one or more MLLP frames; per frame the listener inspects MSH-9 to pick the matching `/api/hl7/v2/...` route and dispatches via `axum::Router::oneshot`. The HTTP response body is the ACK envelope, which the listener writes back framed.
- The listener does not use HTTP bearer authentication. See the [deployment settings](../../operations/deployment.md) for `PAS_HL7_TLS_CERT_FILE`, `PAS_HL7_TLS_KEY_FILE` and `PAS_HL7_TLS_CLIENT_CA_FILE`.

The framing primitives (`read_frame` / `write_frame`) live in [`src/hl7v2/mllp.rs`](../src/hl7v2/mllp.rs); the listener in [`src/hl7v2/listener.rs`](../src/hl7v2/listener.rs).

### Outbound HL7 v2

The [MLLP publisher](../src/streaming/hl7v2_publisher.rs) builds messages from the encounter or appointment, local bed data where needed and demographics from `person-service`. See the [outbound mapping](#outbound-mapping) and [runbook](../../operations/runbook.md#hl7-v2-posting-and-delivery).

### Limitations

- A word (`UNKNOWN`, `N/A`), zeros only or a sign in PID-3.1, MRG-1.1 or SCH-1.1 is no number (`identifiers::names_nothing`, FR-257, FR-259).
- MLLP TCP listener is opt-in via `HL7V2_MLLP_BIND` (typically `:2575`). When off, the HTTP endpoints are the only path. The MLLP listener routes incoming frames to the same handlers as the HTTP endpoints — there is no separate dispatch path.

### Lifecycle messages

- **ADT^A08 and ADT^A31** update the existing record in `person-service`. Omitted, empty and explicitly null fields leave the corresponding values in place (FR-260).

- **ADT^A11 (cancel admit)** → `/api/hl7/v2/cancel-admit`. Reverses a
  wrong admit: locates the patient's currently-open admission by
  PID-3.1, releases the active `BedAssignment`, flips the bed to
  `Cleaning` (the regular `Occupied → Cleaning` transition), moves the
  encounter to `Cancelled`. The `admissions` row is **preserved** so
  the erroneous admit stays visible in patient history. Outbox event
  `EncounterCancelled` with `reason: "hl7v2_a11"`.

- **ADT^A13 (cancel discharge)** → `/api/hl7/v2/cancel-discharge`.
  Reverses a wrong discharge: locates the most-recently-discharged
  admission by PID-3.1, deletes the `discharges` row, force-flips the
  bed back to `Occupied`, force-sets the encounter back to
  `InProgress`, inserts a fresh active `BedAssignment` for the original
  bed. The original bed must currently be in `Available` or `Cleaning`
  — anything else (`Occupied` by another patient, `Reserved`,
  `OutOfService`) returns AE because the discharge can't be safely
  undone. The two state-machine bypasses (`Finished → InProgress` on
  the encounter; `Available|Cleaning → Occupied` on the bed) are the
  **only** documented exceptions to spec.md §5.4 and are gated to this
  flow only. A patient made an outpatient before the discharge gets no
  bed back (FND-143). Outbox event `EncounterDischargeCancelled`.

### v0.6 batch envelope

`POST /api/hl7/v2/batch` accepts the standard HL7 v2 batch envelope and
dispatches every contained message to the matching single-message
handler. Wire shape:

```text
FHS|^~\&|sender|FAC|recv|FAC|datetime||...     ← optional file header
BHS|^~\&|sender|FAC|recv|FAC|datetime||...     ← optional batch header
MSH|^~\&|...|ADT^A28|MSG-1|P|2.5
[segments]
MSH|^~\&|...|ADT^A01|MSG-2|P|2.5
[segments]
...
BTS|<msg_count>                                ← optional batch trailer
FTS|<batch_count>                              ← optional file trailer
```

Rules:

- Up to **1000 messages per transmission** (`MAX_BATCH_MESSAGES`).
  Anything larger → `200 + AR` envelope with a diagnostic.
- **Per-message independence**: each contained `MSH` is dispatched to
  the same handler the HTTP single-message route would use. A bad
  message returns its own `MSA|AE|<msg-id>` inside the envelope; the
  surrounding messages still process. Matches FHIR `batch` Bundle
  semantics.
- **One batch per request**: more than one `BHS` (multi-batch files)
  → `200 + AR`. Real-world senders almost always emit one batch per
  transmission anyway.
- **`BTS` count is informational**: the parser does not enforce that
  it matches the actual message count. Some senders get it wrong;
  rejecting them helps nobody.
- **HTTP status** is 200 for an ACK. A malformed envelope, a second batch or more than 1000 messages gives a single AR. For a parsed batch, check each ACK in the response envelope.

- **MLLP path**: the listener routes any payload starting with `FHS`
  or `BHS` to `/api/hl7/v2/batch`, so the batch surface is reachable
  over MLLP without a second listener.
- **Response shape**: one batch ACK envelope:

  ```text
  BHS|^~\&|PAS|FAC|<original_sender>|FAC|<now>||ACK-<original_batch_id>|P|2.5
  MSH|^~\&|PAS|FAC|...|ACK|MSG-1|P|2.5
  MSA|AA|MSG-1
  MSH|^~\&|PAS|FAC|...|ACK|MSG-2|P|2.5
  MSA|AE|MSG-2|<diagnostic>
  ...
  BTS|<n>
  ```

The publisher sends individual messages. Batch processing is inbound only.

Sample payload: [`examples/hl7-batch-adt.txt`](../examples/hl7-batch-adt.txt).

### Outbound mapping

`HL7V2_OUTBOUND_PEER` enables the following events. Selection depends on the event type alone. Prevent a downstream receiver from routing messages back to the same PAS. Charges, merges, staff and bed changes have no outbound MLLP message.

| Outbox event | MSH-9 |
|---|---|
| `EncounterRegistered` | `ADT^A04` |
| `EncounterAdmitted` | `ADT^A01` |
| `EncounterPreAdmitted` | `ADT^A05` |
| `EncounterPreAdmitCancelled` | `ADT^A38` |
| `EncounterPromotedToInpatient` | `ADT^A06` |
| `EncounterDemotedToOutpatient` | `ADT^A07` |
| `EncounterCancelled` | `ADT^A11` |
| `EncounterTransferred` | `ADT^A02` |
| `EncounterTransferCancelled` | `ADT^A12` |
| `EncounterDischarged` | `ADT^A03` |
| `EncounterDischargeCancelled` | `ADT^A13` |
| `AppointmentBooked` | `SIU^S12` |
| `AppointmentRescheduled` | `SIU^S13` |
| `AppointmentModified` | `SIU^S14` |
| `AppointmentCancelled` | `SIU^S15` |
| `AppointmentNoShow` | `SIU^S26` |

An AA finishes delivery. AR rejects it permanently. AE, an unexpected code or an unreadable reply allows a retry (NFR-32). The [publisher tests](../tests/hub_hl7_publisher_test.rs) cover the mapping and outcomes.

## Limitations & gotchas

- The exporter loads everything into memory before flushing. For 10k+ patient tenants, prefer the paged FHIR Bundle.
- TSV is not Unicode-quoted. If a demographic field ever contains a literal tab, the row will be split incorrectly. Guard at the data-entry layer.
- XML's `<active>` is `true`/`false` lowercase, not `True`/`False`. The deserializer is case-sensitive on booleans.
- The `id` field on import accepts an empty string — a fresh UUID is allocated. Use this to bulk-load new patients without picking UUIDs ahead of time.
- `gender` values outside the four enum tokens silently round to `unknown`.
