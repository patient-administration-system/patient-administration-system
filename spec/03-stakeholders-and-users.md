# 3. Stakeholders and users

| Role | Keycloak role | What they do |
|---|---|---|
| Patient | `patient` | Signs in; reads their own appointments and portal messages |
| Staff | `staff` | Calendar, waitlist, schedule, patient search |
| Administrator | `admin` (also has staff access) | As staff, plus editing message templates |
| Operating Department Practitioner (ODP) | `staff` | Works across the three areas of the operating theatre: anaesthetics, surgery and recovery. Works alongside anaesthetists, manages airways, prepares patients for anaesthesia, assists the surgical team, maintains patient safety, anticipates problems, responds to emergencies and looks after patients as they wake up after surgery. This system records none of that clinical work (§2); an ODP uses it with the same access as other staff |
| Integrating system | API bearer token | Calls the REST API; receives events |
| Clinical Safety Officer | n/a (not yet named) | Owns the hazard log (see DTAC-1) |
| Deploying organisation | n/a | Hosts, holds DSPT/ICO/Cyber Essentials, owns its DPIA |

A patient is linked to a record by the `person_id` attribute on their identity-provider account. That link is set by an administrator after identity checks made outside this system (see §16, question 2).

## Role against area (OFH-6)

Checked 2026-11-02 against `patient-administration-system-ui-with-svelte/src/routes/**/+page.server.ts`, `src/lib/server/guard.ts` and `patient-administration-system-with-rust/src/api/rest/user_auth.rs`. The realm has three roles (`patient`, `staff`, `admin`); there are no finer capability flags.

| Area | Patient | Staff | Administrator | Where it is enforced |
|---|---|---|---|---|
| My appointments, my messages, reply links (`/my/*`, `/r/*`, `/o/*`) | own records | no | no | UI: the patient's own `person_id` scope |
| Appointments, schedule, waiting list, waits, history, patient search | no | yes | yes | UI: `requireStaff`; API: the UI's service token |
| Tolerances: read | no | yes | yes | UI: `requireStaff` |
| Tolerances: set, reset, acknowledge an alert | no | no | yes | UI: `requireAdmin`; **API: `administrator_only`** (a verified token needs `access=admin` or `svc=true`) |
| Reminder and message templates (`/admin/reminders`) | no | no | yes | UI: `requireAdmin` |
| Operational metrics, the outbox and its dead letters, notification subscribers (`/api/admin/*`, `/fhir/Subscription`) | no | no | yes | **API: `administrator_only`** |
| Record holds and retention dispositions, reads included (`/api/patients/{id}/record-holds`, `/api/patients/{id}/retention-dispositions`, `/api/record-holds*`, `/api/retention-dispositions/cleared`; FR-254) | no | no | yes | **API: `administrator_only`**; no page in the UI |
| Audit log reads, bulk patient exports, and safety/governance gates (`/api/audit/*`, the API dashboard audit panel and `/dashboard/audit` (FR-286), `/api/patients/export.*`, `/api/noshow/reviews`, `/api/noshow/rollout/*`, `/api/follow-up-policies/*`, `/api/virtual-ok-services/*`, `/api/analytics/deprivation-lookup`, `/api/identity-proofings/*` writes) | no | no | yes | **API: `administrator_only`** |

**What this shows, plainly.**

- The tolerance writes/acknowledgements, metrics, subscriber routes, audit reads, bulk exports, and safety/governance gate writes are refused for a non-administrator at the API. For other staff-against-administrator splits the UI enforces the role, because the UI's backend-for-frontend holds a trusted service token (`svc=true`), which the API's policy lets do anything. A caller who reaches the API with a verified token that has `access=write` is limited by the token's write level, not by a staff or administrator role. That level does not include deleting or merging patients, by REST or by an HL7 v2 message, alone or in a batch (FR-289).
- Tested by `tests/user_auth_test.rs` `administrator_only_routes_refuse_a_user_without_the_admin_attribute`. It covers at least one route from each administrator row. Each is refused with `403` for a read-only token and for an `access=write` token, and let through for `access=admin` and for the service token. Reading tolerances and the staff routes stay open to a write user. The staff-against-administrator splits that only the UI enforces have no API test, because the API does not enforce them.
- There is no per-area capability (scheduling, waiting list, billing, analytics, clinical data). Whether a board needs them is a question for the first deployment (OFH-6); none has been asked for.
- The first administrator is created in the identity provider (Keycloak), not in this system, so the "once only, secret-protected bootstrap" idea has nothing to apply to here. The development realm ships an `admin` user with a development password; `governance/mfa-plan.md` and `SECURITY.md` cover production.
- Tests: `tests/unit/guard.test.ts` and `tests/unit/route-guards.test.ts` (UI); `tests/user_auth_test.rs` (API, database). A test per row of this table was not written: the rows above are from reading the code.

## Approvals: who may approve what (TSC-9)

Inventory made 2026-12-13 from the schema and the code. The question for each row: may the person who approves be the person who asked? Only the first row has an answer. Each other row needs a person (the deploying organisation's service owner, with the Clinical Safety Officer for the clinical ones) to decide. A refusal goes in the database with a test, as the first row's does. **Decision** says what is decided; "open" means nobody has decided yet, and the PAS allows it today.

| Approval | Who asks, who approves (stored as) | Same person refused today? | Decision |
|---|---|---|---|
| A session template version makes slots (NEW-8) | `session_template_versions.proposed_by`, `approved_by` | **Yes**, in the database: `chk_template_version_approval` compares the two names trimmed and in lower case. Tested by `new8_templates_test::a_version_makes_slots_only_once_a_different_person_approves_it_and_generating_is_reproducible` | Refused (decided when built) |
| A service's follow-up policy (`follow_up_policies`) | `approved_by` only: one act, no proposer stored | Cannot arise: nobody is recorded as asking | Open: should a policy be proposed by one person and approved by another? |
| A service may offer virtual visits (`virtual_ok_services`) | `approved_by` only | Cannot arise, as above | Open, as above |
| A WhatsApp template is approved for sending (`whatsapp_template_approvals`) | `approved_by`; the template's author is not stored against it | Not compared | Open: should the author of a template's wording be kept from approving it? |
| No-show score fairness review and clinical safety review (`noshow_reviews`, two kinds) | `reviewer` per review | No: one person may give both reviews | Open: should the two reviews need two different people? |
| A clinic goes live with the no-show score (`noshow_rollout.changed_by`) | `changed_by`, after both reviews | No: a reviewer may also make the clinic live | Open: should going live need someone other than the reviewers? |
| Waiting-list validation: keep or remove an entry (`validation_items`) | `asked_by`, `letter_sent_by`, `decided_by`, `reinstated_by` | No: one person may ask, decide and reinstate | Open: should a reinstatement need someone other than the person who decided the removal? |
| Patient-initiated follow-up review: discharge or extend (`pifu_episodes`) | `opened_by`, the reviewer, `urgent_override_by` | No | Open |

**Not approvals, so left out:** a patient's reply applied by write-back (`writeback`: rules apply what the patient asked, and no member of staff approves it); a communication-needs review (`needs_reviewed_by`: a check of what is recorded, not of what someone asked for).
