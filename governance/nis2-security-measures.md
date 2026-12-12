# Security measures against NIS2 Article 21 (DRAFT)

**What this is:** for a deploying organisation that is an essential or important entity under NIS2 (Directive (EU) 2022/2555, Annex I, health), a statement of what this software and this project provide against each measure in Article 21(2), what the organisation must do itself, and what is missing. The organisation's duties under Article 21 are its own; a supplier can only make them easier to meet, and Article 21(2)(d) and 21(3) make the supplier's practices part of the organisation's risk assessment.

**Status:** first draft, 2026-12-12 (EU-5). Written from the repository and checked against it on that date. **Not legal advice; no lawyer, auditor or security officer has read it.** The national law that transposes NIS2 in the deployer's Member State decides the details, and Commission Implementing Regulation (EU) 2024/2690 sets technical requirements only for certain digital-infrastructure and digital-provider entities, not for a health care provider. Where a statement here and the code disagree, the code is right and this page is wrong: report it.

"Project" means this repository and its maintainers. "Deployer" means the organisation that runs the software.

## The measures

### (a) Risk analysis and information-system security policies

- **Project:** [`SECURITY.md`](../SECURITY.md) (the project's security policy: reporting, commitments, severity, disclosure, supported versions). The clinical hazard log ([`clinical-safety.md`](clinical-safety.md), checked in CI by `scripts/check-hazard-log.py`) and its mapping onto ISO 14971 ([`risk-management-iso-14971.md`](risk-management-iso-14971.md)). The [DPIA draft](dpia.md). An inventory of every use of cryptography ([`cryptography-inventory.md`](cryptography-inventory.md)) and of every database column that holds personal data ([`personal-data-inventory.csv`](personal-data-inventory.csv)); both are enforced by checks that fail when something new is not listed.
- **Deployer:** its own information-security policy and risk analysis, covering the whole deployment (network, identity provider, hosts, backups, people), approved by its management body (Article 20).
- **Missing:** none of these drafts is signed off; no clinical safety officer or security officer is named (SAFE-1, PQC-1).

### (b) Incident handling

- **Project:** [`operations/incident-response.md`](../operations/incident-response.md): the clocks (NIS2 Article 23's 24-hour early warning, 72-hour notification and one-month final report; GDPR Articles 33 and 34), the roles to name, the first hour, and what the software can answer. The software keeps an append-only audit log of changes and of reads of patients' records, including searches across patients; lists what one account or one address did; exports the audit log with a row count and a SHA-256 digest (FR-252); and has one switch that pauses every outgoing patient message (FR-248). The project's own handling of a vulnerability report is in `SECURITY.md` sections 2 to 5.
- **Deployer:** name the people, wire up alerting ([`operations/alerts/pas.rules.yml`](../operations/alerts/pas.rules.yml) is an untested example), copy the audit export somewhere the database owner cannot alter, and practise the procedure.
- **Missing:** the procedure has never been exercised; nothing schedules the audit export; the PAS cannot revoke an issued token or sign everyone out (that is done in the identity provider).

### (c) Business continuity: backups, disaster recovery, crisis management

- **Project:** `scripts/backup.sh` writes a dump that is checked readable before it replaces the previous one; `scripts/restore-test.sh` and `scripts/restore-drill-test.sh` restore into a throwaway database; `scripts/keycloak-restore-drill.sh` restores the identity provider's database and proves a sign-in works (OPS-8). The order of a coordinated restore of the PAS, the identity provider and the upstream services is in [`operations/backup-and-restore.md`](../operations/backup-and-restore.md). Chaos tests ([`chaos-testing.md`](chaos-testing.md)) show how the service behaves when its database or upstreams fail.
- **Deployer:** backup frequency, retention, off-site copies, encryption of the dumps (the project does not encrypt them), recovery time and recovery point objectives, and a crisis plan, including how clinics work while the PAS is down.
- **Missing:** no objectives are set; the drills have run on a developer's machine, not on a production-sized database.

### (d) Supply-chain security

- **Project:** `cargo deny` refuses any known-vulnerable, yanked, unlicensed or off-registry crate ([`deny.toml`](../deny.toml), with the one accepted advisory and its reason); `pnpm audit` fails the UI build on a high or critical advisory; Dependabot proposes updates weekly; new package versions wait a day before use; every third-party GitHub Action is pinned to a commit; a release ships CycloneDX SBOMs and its container images carry build-provenance attestations ([`release.yml`](../.github/workflows/release.yml), [image provenance](../operations/deployment.md#image-provenance)).
- **Deployer:** treat this project as a supplier in its own supply-chain assessment: check the attestations before deploying an image, keep the SBOMs, and assess the other suppliers (identity provider, hosting, message carriers, the person and worker services).
- **Missing:** the project is maintained by one person (see [`MAINTAINERS.md`](../MAINTAINERS.md)) and offers no contract or service level; a deployer that needs one must arrange it.

### (e) Security in acquisition, development and maintenance, including vulnerability handling and disclosure

- **Project:** production Rust forbids `unsafe`; Clippy with warnings as errors; CodeQL on every push and weekly; `actionlint` and `zizmor` on the workflows; tests aimed at security (security headers and Content-Security-Policy in a browser, a patient reaching only their own record, the audit identity taken from the verified token, no personal data in logs or errors); weekly fuzzing of the parsers that take outside input and weekly mutation testing where a surviving mutant would hurt. A change is spec, code and test together, and the whole gate runs before a push. Vulnerability reporting and coordinated disclosure: `SECURITY.md`.
- **Deployer:** keep to supported versions (`SECURITY.md` section 7), apply fixes, publish its own reporting contact (`/.well-known/security.txt`), and change every development default listed in [`operations/deployment.md`](../operations/deployment.md).
- **Missing:** no outside penetration test (DTAC-10).

### (f) Assessing whether the measures work

- **Project:** each requirement names its test; `scripts/check-nfr-tests.py` fails when a non-functional requirement has none; a local gate record is kept per commit; the weekly fuzz, mutation and load runs report in CI. Two weekly runs that had failed unnoticed for three weeks were found and fixed on 2026-12-12 (QUAL-18, PERF-2), which was itself a finding: nobody was told when a scheduled run failed. Since then the local gate ends by listing the last scheduled run of each workflow and warning when one failed (`scripts/check-scheduled-runs.sh`, `just scheduled`); that reaches whoever runs the gate, not an on-call person.
- **Deployer:** its own audits, and Article 32 and 33 supervision by the competent authority.
- **Missing:** an outside assessment of any kind; an alert on a failed scheduled run that reaches someone who is not running the gate.

### (g) Basic cyber hygiene and training

- **Project:** secrets only from the environment, redacted from debug output; no secret in the repository except labelled development defaults; the operator front-end refuses to start in production on a public address unless the deployer says a sign-in stands in front of it (DASH-1).
- **Deployer:** training for staff and administrators, including the management body (Article 20(2)), and hygiene on the hosts and network.
- **Missing:** no training material ships with the project.

### (h) Cryptography and encryption

- **Project:** the [cryptography inventory](cryptography-inventory.md) lists every use, its algorithm and library, and its exposure to a future quantum computer; TLS through `rustls` with `aws-lc-rs`, offering hybrid post-quantum key exchange first where the code makes the connection; HL7 v2 over TLS with client certificates; sign-in tokens are PASETO v4.public with the algorithm fixed by the verifier. See [TLS](../operations/deployment.md#tls).
- **Deployer:** TLS at its proxy, PostgreSQL's `ssl_groups`, encryption of disks and backups, key management, and the policy that says which of these is required.
- **Missing:** owners for each row (PQC-1); what the deployer's keys protect (PQC-3); a measurement of each deployed hop (PQC-5).

### (i) Human-resources security, access control and asset management

- **Project:** roles checked on the server for every UI page and action; per-user tokens at the API with attribute-based rules (`PAS_REQUIRE_AUTH=true`), including a service token limited to one integration (TSC-5); patients reach only their own record; a rate limit, a lock-out after repeated failed sign-ins at the API, and refusal of a change repeated in a loop; the SBOMs and the two inventories as the software's asset lists.
- **Deployer:** joiners, movers and leavers in the identity provider; periodic review of who holds which role; the list of its own assets.
- **Missing:** per-user authentication at the API is opt-in; the "not before" that revokes a person's or an integration's earlier tokens needs the authentication service's owner (TSC-5).

### (j) Multi-factor authentication and secured communications

- **Project:** the shipped identity realm requires a password and a one-time code for staff and administrators, with brute-force limits ([`mfa-plan.md`](mfa-plan.md)); outgoing messages to patients obey opt-outs and quiet hours ([`messaging-rules.md`](messaging-rules.md)).
- **Deployer:** the same rule in its own identity provider (the shipped realm is for development); its own secured voice, video, text and emergency communications, which the PAS does not provide.
- **Missing:** nothing in the PAS checks that a deployer's identity provider enforces the second factor.

## Review

Review at each minor release and when a measure's evidence changes. Open items are in [`tasks.md`](../tasks.md) under EU-5.
