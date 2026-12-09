# 16. Open questions

1. Who is the Clinical Safety Officer? (DTAC-1)
2. How is a patient's identity proven before an account is linked to a `person_id`? Which digital identity scheme does each deployment use (a national login, a bank identity, an eID), and how is it integrated, rather than recorded by staff? (DTAC-9)
3. Do pilots need per-person tokens at the API (a full authentication service), or is the UI's server acting for people via `pas-token-issuer` and `X-On-Behalf-Of` enough? (DTAC-4)
4. ~~When to move to `loco-rs` 1.x, which needs `sea-orm` 2 across the crate.~~ **Done 2026-10-21 on a branch (DEP-2); the migrations crate needs a 0.3.0 release because its `sea-orm` requirement changed.**
5. What is the written consent basis for each message channel, before WhatsApp or Apple Messages are switched on? (NOT-5, DTAC-2)
6. Should a template change need a second person's approval before it goes live?
7. Which carrier per channel, given NHS-approved supplier constraints?
8. Who reviews the machine-translated catalogues, in particular Welsh? (REF-5)
9. Which deprivation index, which postcode file and which licence will the health board use to fill the equity bands, and who builds the file? (`governance/deprivation-data-route.md`)
10. Is the no-show score a medical device, and who is the named fairness reviewer and clinical safety reviewer? Which clinic goes live first, and why that one? (`governance/noshow-model.md`, `governance/noshow-evaluation.md`)
11. What are the current Welsh Ambulance Service NEPTS criteria and booking route, and who may request transport for a patient? (`governance/nepts-criteria.md`)
12. Who may use the analytics feed, under what data-sharing terms, and should the open feed be replaced by a fixed monthly publication? (`governance/analytics-differencing.md`)
13. Should a failed reminder send be retried within its step's window, rather than left to the next step and the call to a person? (`governance/chaos-testing.md`)
14. ~~Who sets the tolerances, and who owns the alerts?~~ **Answered 2026-10-21: the project administrator sets the real tolerance numbers and owns the alerts.** Still open under this: how the project administrator is told when an alert opens (no carrier exists yet, NOT-3). Setting, clearing and acknowledging are now limited to that role (FR-165), taken to be the existing `admin` role. The built-in defaults are starting points only. (TOL-1)
15. Who in a referring organisation should be told when a referral is booked, returned, redirected, closed or missed, by what route, and under what agreement? Does any referral-handling service want `information_requested`, `deferred` or `cancel_requested` states? Is a Welsh specification (rather than the English BaRS and eRS) the one to follow? (`spec/compare/patient-care-coordination/index.md`, PCC-3, PCC-4, PCC-7)
16. Which CI should the project depend on, and does anything on GitHub actually cost money? The repository is public, so standard hosted runners are free (`plan.md` §16); the stated problems are outages and a disk-full failure on 2026-11-03. What would you pay for, if anything: a small Linux host, or a second service? (QUAL-44)
17. What may the local gate's result mean: a record only, a `ci/local` commit status, or a required check? Who reads it besides its author? (QUAL-43)

18. Who holds the Manchester Triage System licence, and is a PAS that only records a category assigned elsewhere (and shows it, and measures waits against it) within what that licence allows? The PAS carries no flowcharts or discriminators and does not compute a category; a licensed triage tool or a trained nurse does. Who is the Clinical Safety Officer for H-17 to H-19? Do the targets run from arrival or from triage? (NEW-25, `governance/clinical-safety.md`)
19. How long must a duplicate HL7 v2 message be recognised after the first (HUB-2: 7 days by default), and do our senders reuse MSH-10 within that time for a different message? Should a dead letter hold its patient's later events (NFR-32), or should a named person be able to release them first? (`plan.md` §19)
20. How will a patient's phone read their own record? The PAS API does not limit a patient credential to its own `person_id`; the web UI's server does (NFR-3). Either the API checks patient-scoped tokens itself, or a mobile backend-for-frontend does what the web UI's server does. Which, and which identity provider signs a phone in? Until it is decided the mobile apps show example data only (NFR-35, spec/mobile-apps).
21. What may a subject access export from the PAS withhold (third-party data, staff names), and who approves an export before it reaches the patient? (OEMR-2, `spec/compare/openemr/index.md`)
22. Should the FHIR API offer Bulk export to a data warehouse and SMART on FHIR scopes to outside apps, and which integrator is asking? (OEMR-7, OEMR-8, OFH-9, TSC-5) **Bulk export decided 2026-12-09 by the owner: yes, and large exports are queued, encrypted, expire and are logged** (FR-243, pseudonymised). SMART on FHIR (OEMR-8) is still open.
23. Should the PAS hold referral letters and scanned forms, and should one installation serve several organisations? (OEMR-11, OEMR-12)
