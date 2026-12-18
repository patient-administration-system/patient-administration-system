# Retention schedule (DRAFT)

**The periods below are placeholders, not advice.** The controller must set them from the NHS Records Management Code of Practice (or the equivalent in Wales and Scotland) and its own policy. The software does not delete anything on a schedule yet: there is no retention job.

| Class | Covers | Placeholder | Today |
|---|---|---|---|
| `record` | Encounters, admissions, appointments, waiting list, referrals, consents | Set by the controller | Kept indefinitely; appointments and encounters are soft-deleted (`deleted_at`) |
| `billing` | Accounts, charges, invoices, payments, coverage | Set by the controller | Kept indefinitely |
| `message` | Generated letters and their rendered text | Set by the controller | Kept indefinitely |
| `audit` | `audit_log`, outbox history and dead letters. From NEW-9 the log also holds a `read` row for each successful read of one patient's records (user, address, client, route; never the query string), an `export_balp` row for each export, an `export` row for each subject access export (OEMR-2), a `disclose` row for each event about a patient sent outside the service, naming the recipients (OEMR-3), and for each bulk export (`export_job`) an `export` row for the request and each download, a `cancel` and an `expire` row (OEMR-7). The export's job row (`export_jobs`) is kept with the log as the record that it happened | Set by the controller; read rows are the larger set and the controller may choose a shorter period for them than for changes | Append-only; never deleted by the application. The controller must decide a period for read rows before go-live (open question) |
| `session` | UI sessions (server memory or Redis) | 8 hours maximum, 30 minutes idle | Enforced (`OIDC_SESSION_HOURS`, `OIDC_IDLE_MINUTES`) |
| `short-lived` | What is kept only to answer a retry: received HL7 v2 messages' keys (`hl7_inbound_messages`, a hash of MSH-10 and the ACK sent) and `Idempotency-Key` answers (`idempotency_keys`, the response as sent); and bulk export files (`export_files`, sealed, OEMR-7) | 7 days (`PAS_HL7_DEDUPE_DAYS`), 24 hours, and an export's `PAS_EXPORT_HOURS` after it is built (default 24, at most 168) | Enforced: removed by the hourly `hl7-dedupe-purge` job (HUB-2, HUB-8); export files by the `exports` job, or at once when the export is cancelled |

## Holds and decisions (FR-254)

- **A hold** stops a patient's records being disposed of. An administrator places it with a reason and releases it with a reason. While one is live, no decision to dispose of that patient's records is accepted, and the patient is left out of the list below.
- **A disposition** is the recorded decision to keep or dispose of one class of a patient's records up to a cutoff date: who, when and why. The database refuses any edit.
- **`GET /api/retention-dispositions/cleared`** lists what may be disposed of now. A disposal job, when there is one, must work from this list and nothing else.

**What a hold does not stop:** a correction staff make in the ordinary way that removes a row (cancelling a discharge or transfer entered by mistake, withdrawing a transport consent), and the clearing of the `short-lived` class, which holds copies and not the record. **For the records manager to confirm** before any disposal is built: the periods, what counts as a patient's last activity, what disposing of a class means (delete, or remove what identifies the person), who may decide, and whether a second person must agree.

## Gaps

- No retention job and no secure-deletion procedure: a decision to dispose is recorded, and nothing acts on it (OFH-3).
- Erasure and rectification requests: the subject-access export exists (`GET /api/patients/{id}/export`); erasure does not, and for health records it is usually refused by law, so the process must be written down.
