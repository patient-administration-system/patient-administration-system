# Comparison: OpenEMR

Researched 2026-12-09 from one page, <https://www.open-emr.org/wiki/index.php/Release_Features> (last edited 2026-07-10), which lists features by release from 4.0.0 to 8.0.0. Nothing was installed or run. Release 8.2.0 and later are listed only on GitHub (<https://github.com/openemr/openemr/releases>), which was **not read**, so anything new since 8.0.0 is missing here. Statements about OpenEMR are the page's own words; statements marked *(general knowledge)* are not from the page and should be checked before they are quoted. Statements about this repository are text searches of `src/`, `spec/`, `governance/` and `podman/`, unless a test is named. The ideas it prompts are in [`plan.md`](../../../plan.md) §22 and `tasks.md` (series `OEMR`).

## What it is

OpenEMR is a long-lived open-source electronic health record and practice-management system for US ambulatory care. The page traces it from 4.0.0 (ONC-certified modular EHR) to 7.0.0 ("ONC 2015 Cures Update certification") and 8.0.0 (released 2026-02-11). **ONC certification of version 7 was retired on 2026-02-27; version 8 is needed to stay certified.** It runs on PHP (8.2 to 8.5 for 7.0.4) with MariaDB or MySQL. *(General knowledge: GPL-3.0 licence, community-maintained since the early 2000s, a large installed base in clinics worldwide.)*

It is a **whole-practice clinical and billing system**: encounters, forms, e-prescribing, lab orders and results, immunisations, clinical decision rules, quality measures (eCQM, QRDA), US claims (X12 837 and 835, ERA posting), eligibility, payments and prior authorisation, plus the administrative middle (calendar, recurring appointments, flow board, recall board, portal, messaging). This repository is an **administrative** PAS (`spec/02-scope.md`): the two overlap in the middle only.

## Feature map against this repository

| Area | OpenEMR (release named where it first appears) | This repository |
|---|---|---|
| Calendar and recurring appointments | Calendar; recurring appointments (4.1.2); recurring-appointment widget and holiday import (5.0.0) | Series (`scheduling/series.rs`), clinic templates, slots, group sessions; working days and holidays in one place (TSC-3, `PAS_HOLIDAYS`) |
| Arrival and in-clinic status | **Patient Flow Board** (4.2.1), patient tracker | Not built; the arrival queue is a decision still open (OFH-5) |
| Recall | **Recall Board** (5.0.1), dated reminders | Follow-up targets on waiting-list entries and their delay report (FR-170), follow-up tasks after a miss (FR-71), PIFU. No board of "due a review and nothing booked" was found |
| Daily reports | Daily summary report (5.0.0), End of Day report (4.2.0), appointment report | Clinic reporting by outcome and slot use (`reports/mod.rs`, FR-109, FR-110); no end-of-day list of appointments still without an outcome was found |
| Reminders and messages | MedEx, birthday reminders, Fax/SMS/Email/Voice module with a **permissions manager** (7.0.4), background email service | Much fuller on appointments: reminder ladder, two-way replies, consent per channel, quiet hours, STOP, ten locales; no fax, and no birthday messages by design |
| Patient portal | Portal since 4.1.0; portal-compliant encounter forms; Related Person portal access planned (7.0.4) | Patient pages and secure messages in the UI; proxies already act for a patient |
| Telehealth | Telehealth core module (7.0.1) | Virtual visits with a phone fallback (FR-150); no video provider yet (NOT-3) |
| Demographics | Multiple addresses, nationality, employer and occupation, USPS address verification, duplicate merge | Delegated to `person-service`; merge arrives as a webhook |
| Interchange | FHIR R4, US Core 8.0, USCDI v5, **SMART on FHIR 2.2**, **Bulk FHIR export 2.0**, OAuth2 with PKCE, OIDC, CCDA, Direct messaging, Swagger | FHIR R5 (and R4 `AuditEvent`), HL7 v2 over MLLP and HTTP, IHE scheduling, OpenAPI. No SMART launch, no bulk export, no document exchange |
| Whole-record export | **EHI export** (ONC b10, 7.0.2): everything held on one patient, and the whole database, in a documented format | `/api/patients/{id}/export` proxies `person-service` (demographics only). The patient enquiry (FR-217) shows PAS-held records but does not export them. The schema map (`spec/19-schema-map.md`) documents every table |
| Security | MFA with TOTP and U2F (5.0.2), **brute-force login prevention** (5.0.2, improved 7.0.2), Argon2 hashing, LDAP and Active Directory, Google Sign-In, login tokens | MFA for staff in Keycloak (`governance/mfa-plan.md`, `sign-in.spec.ts`). **The development realm has no brute-force protection set** (`bruteForceProtected` is absent from `podman/keycloak/pas-realm.json`) |
| Audit | ATNA logging (4.0.0), **disclosures** (4.0.0), **print logging** (4.2.1), document SHA-1 checks | Audit log with BALP export (FR-190), audited reads and searches (OFH-2), named print batches (NOT-7). No per-patient list of what was sent to whom |
| Documents | Documents, scanned notes, DICOM viewer, document templates, PDF labels | Letters and templates only; no stored documents |
| Operations | Docker, Kubernetes, Raspberry Pi images, multisite, CLI install, backup, background services | Podman development stack, signed images with SBOMs, backup and restore drill (OPS-5, OPS-6); one organisation per installation; jobs run in-process with no status view found |
| Languages | 34 languages, right-to-left (4.2.2), an in-app **language editor** | Ten locales including `ar-001` (right-to-left), a visible-English check and recorded translation review |
| Customisation | **Layout editor** for forms and demographics, layout-based transactions, module manager | Configuration by settings and profiles checked at start-up (FR-221); no custom fields |
| Assurance | ONC certification per major version; an annual **Real World Testing** plan and report (7.0.1, 7.0.3) | DTAC self-assessment, hazard log, DPIA material, generated implementation status; no dated review of the self-assessment and no per-release conformance evidence |

## Where it is ahead, and worth studying

1. **Whole-record export as a requirement, not a feature.** The ONC EHI export rule forced OpenEMR to export *everything* it holds on one patient. The UK equivalent is a subject access request (UK GDPR Article 15). Our patient export returns demographics from `person-service`, not the appointments, letters, replies, consent, contact log and waiting-list history this service holds.
2. **Brute-force login prevention.** A security control OpenEMR has had since 5.0.2. Ours lives in Keycloak and is not switched on in the realm we ship.
3. **Accounting of disclosures** (4.0.0). A per-patient list of what left the system, to whom and when. Our outbox, HL7 publisher, carriers, print batches and transport client each record their own sends, but nothing answers "who has been sent this person's data?" in one place.
4. **Flow board and recall board.** Two screens front desks use every day: who has arrived and where they are; who is due back and has nothing booked.
5. **End-of-day view.** A daily close that shows what is unfinished. In NHS terms, an appointment still without an outcome at the end of the day is a known data-quality and RTT problem.
6. **Background services status** (4.1.2). Staff can see whether the scheduled jobs ran.
7. **Certification with a shelf life.** Version 7's certificate was retired; staying certified meant upgrading. An assessment is valid for a version and a date, not for ever.
8. **Real World Testing.** A yearly, published plan and report of how the certified interfaces behaved in real use.
9. **SMART on FHIR and Bulk FHIR export.** The standard way for third-party apps and data warehouses to read a record: app launch with scopes, and asynchronous NDJSON export.
10. **Breadth of languages** and a community that keeps them; we have fewer, reviewed.

## Where we are ahead

- **Appointments as a safety process:** reminder ladder with purpose re-checked at send (TSC-2), replies, offers, backfill, standby, interpreter and transport coordination, the equity guardrail on any score.
- **Waiting lists and RTT clocks** with legal moves only (FR-234), validation campaigns, suspected-condition clocks: none of this is an OpenEMR concept in the page.
- **Optimistic concurrency** on writes (`If-Match`, OFH-1, OFH-10).
- **Assurance as code:** database tests that cannot skip, a personal-data inventory checked against the schema, hazard log, chaos tests, a generated status page.
- **Not American-shaped:** no NPI, USPS, X12 or US Core assumptions in the core (QUAL-40), Welsh first.
- **Delegated identity:** one master patient index outside this service, so duplicates and merges are not ours to get wrong.

## Not taken, and why

- **Everything clinical:** e-prescribing (WENO, NewCrop), labs, immunisations, CDR, eCQM and QRDA, PHQ-9 and GAD-7, the eye form, growth charts, Track Anything, syndromic surveillance, DICOM. Out of scope (`spec/02-scope.md`) and would bring DCB0129, DCB0160 and medical-device questions.
- **US billing and payer work:** X12 837 and 835, ERA posting, eligibility (270/271), prior authorisation, payment processors, dunning statements, fee schedules.
- **US-only rules and services:** USCDI, US Core, ONC criteria, USPS address verification, NPI lookup, Direct messaging, etherFAX. The UK counterparts (PDS, PAF, NHSmail and MESH) belong to other services or to a deployment's integration.
- **Demographics features** (several addresses, nationality, employer, duplicate merge): `person-service` owns them.
- **An in-app layout editor and language editor:** both let a running system change what it records or says without review. Custom fields would bypass the personal-data inventory test; in-app translation would bypass `governance/translation-review.md`.
- **Birthday messages:** no purpose under `governance/messaging-rules.md`.
- **Google Sign-In, LDAP:** the identity provider's choice, not the PAS's.
- **Kubernetes manifests:** wait until a deployer asks; the signed images are enough to start.

## Assessment

**Maturity.** OpenEMR is mature, broad and certified, with two decades of releases and a release rhythm driven by US regulation (ONC Cures, USCDI versions, US Core versions). Its release notes are long lists of "improvements and fixes" across dozens of modules, which shows breadth and also the cost of it: much of each release is keeping up with PHP versions and US rule changes.

**Fit.** Not a replacement, not a dependency, not a fork candidate: other stack (PHP), other scope (clinical and US billing), other jurisdiction. It is a good **checklist of what a mature system is expected to have**, and four of its long-standing features expose real gaps here (brute-force protection, whole-record export, disclosure accounting, end-of-day outcomes).

**Licence.** *(General knowledge)* GPL-3.0. This work copies no code and no text; ideas are re-specified from our own scope. Do not copy OpenEMR code into this repository without checking the licence's effect on ours.

**Limits.** One page read; the GitHub releases from 8.2.0 and the 8.0.0 changelog were not. "Not found" means a text search.

## Advice

Adopt, in this order (details and acceptance in `tasks.md`, series `OEMR`):

1. **OEMR-1** brute-force protection in the realm and the production guidance: small, and a security gap.
2. **OEMR-2** a subject access export of everything this service holds on one person, driven by the personal-data inventory so a new table cannot be left out.
3. **OEMR-3** a per-patient disclosure log.
4. **OEMR-4** appointments still without an outcome at the end of the day, as work items in the TSC-1 queue.
5. **OEMR-5** a status view of the scheduled jobs.
6. **OEMR-6** check whether a recall view is needed beyond FR-170 and PIFU.
7. **OEMR-9** and **OEMR-10**: the DTAC self-assessment gets a version and a review date, and each release gets its conformance evidence.
8. Decisions, no code until made: **OEMR-7** bulk export (with OFH-9), **OEMR-8** SMART app launch and scopes (with TSC-5), **OEMR-11** stored documents, **OEMR-12** several organisations on one installation. The flow board joins **OFH-5**.
