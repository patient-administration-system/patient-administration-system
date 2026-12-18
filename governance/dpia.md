# Data Protection Impact Assessment (DRAFT, needs a DPO)

Structure follows DTAC C2.2.2. Facts come from the code; judgements are marked **[controller to decide]**. Nothing here is legal advice or has been reviewed.

## 1. The product and how it processes data
Administrative hospital system: admissions, appointments, waiting lists, letters, consent, billing, audit. Patients can sign in to read their own appointments and portal messages. See [`../spec/02-scope.md`](../spec/02-scope.md).

## 2. Data fields
Every column is classified in [`personal-data-inventory.csv`](personal-data-inventory.csv). Core demographics and contact points live in `person-service` and are fetched when a message is sent, while the PAS also stores limited local communication and analytics support tables (`patient_communication_profiles` including verified mobile numbers and language preferences, `person_demographics` coarse age/deprivation/ethnicity bands for equity analytics, `message_optouts`, `whatsapp_optins`, `reasonable_adjustments`, and `identity_proofings`).

## 3. Data flows
[`data-flow.md`](data-flow.md).

## 4. End-user security controls
- Patients and staff sign in through OpenID Connect (code flow with PKCE); the ID token is verified (signature, issuer, audience, `azp`, expiry, nonce). Sessions are server-side; the cookie is httpOnly and `__Host-` prefixed; 8 hours maximum, 30 minutes idle.
- Roles `patient`, `staff`, `admin` are checked on the server for every page and form action. A patient can read only the record named by their verified `person_id` claim.
- The shipped Keycloak realm requires TOTP MFA for `staff` and `admin` (composite with `staff`) accounts ([`mfa-plan.md`](mfa-plan.md)). Patient portal access requires a staff-recorded identity proofing (`identity_proofings`).
- The API supports signed per-user PASETO v4.public tokens (`PAS_REQUIRE_AUTH=true`) with actor attribution; legacy shared bearer token mode is opt-in only (`PAS_ALLOW_LEGACY_API_TOKEN`).
- **Gaps:** `PAS_REQUIRE_AUTH` is not yet enforced by default; no production secret store for token signing keys; no staff UI screen yet to record identity proofings; the separate Rust operator frontend (`patient-administration-system-frontend`) has no sign-in yet (`AXA-3`); the API does not yet enforce patient-scoped credentials for direct mobile clients (`NFR-35`).
- On- and off-boarding: accounts are created and disabled in the identity provider. No process is documented. **[controller to decide]**

## 5. Technical and organisational measures
- In transit: TLS is the deployer's responsibility (the UI sets HSTS on HTTPS requests). At rest: PostgreSQL disk encryption is the deployer's responsibility.
- The UI sends a strict Content-Security-Policy and the standard security headers (tested).
- Audit log written in the same transaction as every change. Under per-user auth (`PAS_REQUIRE_AUTH=true`), `user_id` comes from the verified token; IP and user agent are recorded from request headers (trusted only behind a controlled proxy).
- Rate limiting per client IP.

## 6. Where data is stored and processed
**[controller to decide]**. The software calls no non-UK service at run time unless configured to (optional telemetry export, webhooks, message senders).

## 7. Staff access
The maintainers have no access to any deployment. The deploying organisation's staff access is governed by its roles.

## 8. Controllers and processors
The deploying organisation is the controller. Processors and sub-processors (hosting, message carriers, identity provider) **[controller to decide]**; none is chosen in this repository.

## 9. Retention and disposal
[`retention-schedule.md`](retention-schedule.md). Holds and disposal decisions are recorded (FR-254); no retention job exists yet.

## 10. Risks and mitigations
| Risk | Mitigation today | Residual |
|---|---|---|
| A message reaches the wrong person (shared or lost phone, stale number) | Real carriers not wired; verified mobile hygiene (`patient_communication_profiles`), single-use hashed reply/offer links, and portal-link templates (NFR-13) | High until real carrier governance and operational review are complete |
| A patient reads another patient's record | Server-side scope from the verified token + identity proofing check; mobile apps demo-only until NFR-35 holds | Medium until digital identity proofing & NFR-35 are completed |
| Audit trail names the wrong person | Verified PASETO token under `PAS_REQUIRE_AUTH=true`; legacy caller-supplied headers otherwise | Medium until `PAS_REQUIRE_AUTH=true` is mandatory |
| Personal data in logs or events | Structured redaction in log senders and BFF error logger; NFR-33 leak tests; some outbox payloads carry free-text fields | Medium |
| A risk score disadvantages a group | Support-only schema guard (`NFR-11`); gated behind `PAS_NOSHOW_SCORE=true` + approved fairness and clinical-safety reviews + per-clinic shadow rollout; age weight off by default | Must be reviewed by CSO & fairness lead before enabling |
| Messages sent without consent or outside hours | Opt-outs (`STOP`/`STOPIO`) enforced at the single send choke point; quiet hours (`PAS_QUIET_HOURS`) enforced on all automated sends ([`messaging-rules.md`](messaging-rules.md)) | Low for opt-out logic; wording & carrier compliance require human review |

## 11. Data subject rights
Access: JSON export (`GET /api/patients/{id}/export`). Rectification: upstream service. Erasure and restriction: no automated procedure yet (`OFH-3`). Objection to messaging: automated `STOP`/`STOPIO` and staff `/api/patients/{id}/channel-optouts` are built; portal self-service opt-out is planned. **[controller to decide]**

## Sign-off
DPO review: not done. Date: none.
