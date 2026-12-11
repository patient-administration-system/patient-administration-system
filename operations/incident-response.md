# Security and personal-data incidents (DRAFT)

**Status: a draft written 2026-12-10 for a deploying organisation to adapt. It has not been exercised, no person is named in it, and no lawyer has read it.** The deploying organisation is the data controller and owns its incident process; this page says what the software can and cannot give that process. The legal clocks below are from public summaries of the law and must be checked against the organisation's own regulator.

A patient-safety incident (someone was or could have been harmed) goes to the Clinical Safety Officer as well: see "Who to tell" in [`runbook.md`](runbook.md). A vulnerability in the software itself is reported to the project through [`../SECURITY.md`](../SECURITY.md).

## People to name before the first incident

| Role | Who | Reached how, out of hours |
|---|---|---|
| Incident lead (decides, keeps the timeline) | not named | |
| Data protection officer | not named | |
| Clinical Safety Officer | not named | |
| Whoever can change the deployment's secrets and restart it | not named | |
| Whoever speaks to the regulator and to patients | not named | |

An incident with nobody in these rows is handled late. Fill them in before go-live.

## The clocks

They start when the organisation **becomes aware**, not when the investigation ends. Send what is known and add to it.

| Rule | Who it binds | What, by when |
|---|---|---|
| GDPR Art. 33 (UK GDPR the same) | the controller | Notify the supervisory authority within **72 hours** of becoming aware of a personal data breach, unless it is unlikely to result in a risk to people. Record every breach, notified or not |
| GDPR Art. 34 | the controller | Tell the people affected **without undue delay** when the risk to them is high |
| GDPR Art. 33(2) | a processor (a host, a carrier) | Tell the controller without undue delay |
| NIS2 Art. 23, as the Member State transposed it | an essential or important entity (a hospital usually is) | An **early warning within 24 hours** of a significant incident, an **incident notification within 72 hours**, a final report within one month, to the national CSIRT or authority |

Other countries have their own (in the United States, HIPAA's breach notification rule; in the United Kingdom, the Data Security and Protection Toolkit's incident reporting). Write the deployment's own row here.

## First hour

1. **Write down the time and what was seen.** Start the timeline now; every later step adds a line.
2. **Do not restart or redeploy yet** unless it is needed to stop the harm: a restart loses the process's memory and the most recent log lines if they are not shipped.
3. **Decide what is at risk:** records read by someone who should not have, records changed, a secret exposed, or the service unavailable. The sections below follow that order.
4. **Tell the incident lead and the data protection officer.** The 72 hours are already running.

## What the software can tell you

Every figure here comes from the database the deployment already has; nothing needs switching on.

| Question | Where |
|---|---|
| Who read or changed one patient's record, when, from which address and client | `GET /api/patients/{id}/audit` (the whole trail, person-service's included) or `/audit/local`. A `read` row is written for each successful read of one patient's records |
| Everything one account did, or everything done from one address, in a period of up to 31 days | `GET /api/audit/actor?user_id=…` or `?user_ip=…`, with `from` and `to` (FR-247). Asking is itself audited |
| What was recorded against one member of staff's own record | `GET /api/practitioners/{id}/audit` |
| What happened to one appointment, admission or other record | `GET /api/audit/entity?entity_type=…&entity_id=…` |
| The latest audit rows across everything | `GET /api/audit/recent` |
| The audit log for a period, for a security team's tools | `GET /api/audit/balp`: FHIR `AuditEvent`s in the IHE Basic Audit Log Patterns shape. The export is itself audited |
| What left the service about a patient, and to whom (messages, exports, transport bookings) | `GET /api/patients/{id}/disclosures` |
| Everything held about a patient, to tell them what was exposed | `GET /api/patients/{id}/subject-access` |
| One request, across the logs | the `X-Request-Id` on every response and log line ([`runbook.md`](runbook.md), "Watching the server"). The UI and the operator front-end pass the id of the page request on to the API, so one page view can be followed across both logs |

Read these with their limits in mind:

- **The address and client in an audit row are trustworthy only with per-user authentication on** (`PAS_REQUIRE_AUTH=true`). Then they are the connection's own for a person calling directly, and what the trusted UI server passed for a person using the UI (NFR-44). Without it the caller writes them. The web UI passes no address today (SEC-5), so those rows have none.
- **The audit log cannot be changed through the application's database connection** (NFR-46). A database administrator can remove that protection, and the PAS keeps no copy of the log elsewhere by itself: if the database host itself is in doubt, so is the log. Copy it out every day with `GET /api/audit/export` (FR-252: yesterday's rows as JSON lines and their SHA-256) to a store the application cannot write to; to check a day later, export it again and compare the `sha256` on the last line with the copy's.
- **The logs carry no personal data by design** (a test reads every line), so they show what was called and by which token subject, not whose record. Join them to the audit log by time and request id.
- **Searches and lists are not audited per patient.** A `read` row is for a read of one patient's records; a list of a clinic's appointments is recorded in the request log only.
- **Log retention is the deployment's.** The server writes to standard output; how long that is kept is set wherever the logs are collected.

## Stopping the harm

| What happened | What to do | What it costs |
|---|---|---|
| A person's account is compromised | Disable the account in the identity provider. API tokens last five minutes ([`deployment.md`](deployment.md), "Issuing API tokens"); the UI session has an idle and a hard limit | There is no list of revoked tokens: a token already issued works until it expires |
| The token issuer's signing key is exposed | Rotate it: a new key under a new `kid`, publish both, switch, then drop the old one at once instead of after the usual wait (same section) | Every token signed with the old key fails; services fetch new ones within their refresh interval |
| The shared `API_TOKEN` is exposed (deployments without per-user authentication) | Change it on the API and every caller, restart | Every caller fails until it has the new one. This mode has no per-person trail: move to per-user authentication |
| A message carrier's signing secret is exposed | List the old and a new secret together in `PAS_CARRIER_SECRETS`, move the carrier over, drop the old | None if done in that order |
| `PAS_WEBHOOK_SECRET` is exposed | Change it here and at every receiver | Receivers refuse events until they have the new one |
| `PAS_EXPORT_KEY` is exposed | Change it, and delete the export files already built | Files already built become unreadable, and every pseudonym changes, so a warehouse can no longer link old and new exports |
| `PAS_CURSOR_KEY` is exposed | Change it on every replica | Lists already open go back to their first page |
| Messages are going to the wrong people, or with the wrong words | `PUT /api/admin/messaging/pause` with `{"reason": "…"}` as an administrator (FR-248). It stops reminders, the reminder ladder, waiting-list offers and messages sent by hand, on every channel but print, on every server, with no restart. `DELETE` the same address to resume | Nothing goes out until it is resumed; tell the clinics. Reminders that came due go out on the next pass after resuming, unless the appointment has passed. Replies and links already sent keep working; a message already with the carrier is not recalled. Alert on `pas_messaging_paused_seconds` so a pause is not forgotten |
| A database credential is exposed | Change the password in PostgreSQL and in `DATABASE_URL`, restart every replica | A short outage |
| Someone is hammering the API | `PAS_RATE_LIMIT_RPM` limits each connecting address; `LOCKOUT_CLIENT_ADDRESS_AFTER_COUNT` refuses an address after repeated `401`s (read its warning first: behind the UI or a proxy it locks everyone out together) | |
| The data may have been changed | Compare with the last backup: [`backup-and-restore.md`](backup-and-restore.md). The restore drill's table-by-table comparison shows what differs | A restore loses everything since the backup; there is no point-in-time recovery unless the deployment set it up |

## Afterwards

- **Tell the people affected** when the risk to them is high: `GET /api/audit/actor` for the account or address concerned gives the rows, and the `read` rows among them name the patients (`entity_id`); `subject-access` gives what was held about each.
- **Record the breach** even when it is not notified (GDPR Art. 33(5)): what happened, its effects, what was done.
- **Tell the project** if the cause was a fault in the software ([`../SECURITY.md`](../SECURITY.md)), so other deployments are warned.
- **Add a row to [`runbook.md`](runbook.md)** for the symptom that was seen first.

## What is missing

Stated so nobody finds out during an incident:

- No revocation of an issued token, and no "sign everyone out" switch in the PAS: both are done in the identity provider.
- The daily copy of the audit log (FR-252) is an API call: nothing schedules it or ships it, and no alert fires when a row is refused by the append-only trigger.
- Alerting is an example only: [`alerts/pas.rules.yml`](alerts/pas.rules.yml) has Prometheus rules for the metrics (`GET /api/admin/metrics`), with thresholds that are guesses and have never run against a live service. Who is paged, and through what, is the deployment's to set up.
- The pause (FR-248) does not recall a message already handed to a carrier, and does not stop what the identity provider sends.
- Nobody has run this page as an exercise.
