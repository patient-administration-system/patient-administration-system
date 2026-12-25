# 4. Glossary

| Term | Meaning |
|---|---|
| ADT | Admit, discharge, transfer: the events that move a patient through a hospital |
| Audit log | The append-only table of who changed or read what, written in the same transaction as the change (NFR-1); the database refuses an update or a delete of a row (NFR-46) |
| Band | How the no-show score is shown to staff: low, medium or high with reasons, never a percentage until calibrated (NFR-11) |
| BFF | Backend-for-frontend: the SvelteKit server that holds tokens so the browser never does |
| Carrier | The company or national service that actually delivers a text, email or call. None is integrated: the senders only log (NOT-3) |
| Clock stop | The one date that ends a suspected condition's wait: first definitive treatment, a downgrade (ruled out), or death |
| CSO | Clinical Safety Officer: the registered clinician accountable for a system's clinical safety under DCB0129 and DCB0160. None is named yet (SAFE-1) |
| DCB0129, DCB0160 | The NHS England clinical risk management standards for a manufacturer of health software (0129) and for the organisation that deploys it (0160) |
| Dead letter | An outbox event that can never be delivered, set aside for a person to replay or skip (NFR-32) |
| DNA | Did not attend: a missed appointment |
| Downgrade | A suspicion of cancer ruled out; it stops the clock |
| DPIA | Data protection impact assessment. A draft exists; no Data Protection Officer has reviewed it (`governance/dpia.md`) |
| DTAC | NHS Digital Technology Assessment Criteria |
| FHIR | HL7's Fast Healthcare Interoperability Resources. The PAS speaks R5 at `/fhir` and R4 at `/fhir/r4` for the IHE Scheduling operations |
| Health board | In Wales, the organisation that runs hospital and community services for an area; the likely deploying organisation |
| HL7 v2 | The older pipe-delimited messaging standard hospitals still exchange (ADT, SIU, DFT messages), over HTTP or MLLP |
| Identity proofing | A member of staff recording that a sign-in account belongs to a patient; the portal shows nothing until it is done (DTAC-9) |
| Ladder | The reminder ladder: messages at set intervals before an appointment that end, for a silent patient, in a task for a person to phone |
| Middle name | A given name after the first. A person may have none or several, and may go by one of them (FR-283) |
| MLLP | Minimal Lower Layer Protocol: the TCP framing HL7 v2 messages travel in |
| MPI | Master patient index: the one list of who each patient is. Here it belongs to `person-service`, not the PAS |
| NEPTS | Non-emergency patient transport service |
| ODP | Operating Department Practitioner: works across anaesthetics, surgery and recovery in the operating theatre |
| Outbox | Table of events written in the same transaction as the change, forwarded afterwards |
| PAS | Patient Administration System |
| PASETO | Platform-agnostic security token: the signed per-user token the API verifies (`docs/decisions/0004-paseto-per-user-tokens.md`) |
| Pathway | One patient's wait for one treatment, from referral to its clock stop; what an RTT clock measures |
| `person_id` | The upstream `person-service` id of a patient |
| PIFU | Patient-initiated follow-up: no routine follow-up is booked, and the patient may ask for one within a set window |
| Point of suspicion | The date a clinician first suspected a condition; the start of a suspected condition's clock (spec 20) |
| Portal | The signed-in area where a patient reads messages (`/my/messages`) |
| Reply link | A single-use link in a message that lets a patient confirm, cancel or ask for another time. Opening it reads; only a button press acts |
| RTT | Referral-to-treatment: the clock measuring a wait for care |
| SCP | Suspected Cancer Pathway (formerly the Single Cancer Pathway) in Wales: 62 days from the point of suspicion to first definitive treatment |
| Shadow | A clinic's first stage with the no-show score: it is computed and recorded but shown to nobody and acted on by nothing |
| Small-cell suppression | Hiding any count below k (never below 5) in the analytics feed, any further cells from which a hidden one could be worked out by subtraction, and a total that is itself below k (FR-90) |
| Standby | A patient who has said they could come at short notice; released slots are offered to them |
| Support only | The rule that a score may add help and may never reduce what a patient is offered (NFR-11) |
| Suspected condition | A condition a referral is made on suspicion of, before a diagnosis: cancer, sleep apnoea, diabetes, dementia and others a profile configures (spec 20) |
| Suspicion profile | The configuration of which conditions are tracked and each one's subtypes, target, cancel rule and booking priority (`PAS_SUSPICION_PROFILE`, spec 20) |
| Trusted-caller mode | The API with no authentication configured: it believes whatever a caller says. For a laptop only; `PAS_REQUIRE_AUTH=true` refuses it |
| Tumour site | The primary cancer site of a cancer suspicion: a subtype, from the list the profile names (the Welsh "Primary Cancer Site Description" in the `wales` profile) |
| Usual name | The name a person goes by, when it is not the first given name they are recorded under: often a middle name (FR-283) |
| WCAG | Web Content Accessibility Guidelines; the UI is checked against 2.2 level AA by automated tests only |
| `worker_id` | The upstream `worker-service` id of a staff member |
