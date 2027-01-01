# Changelog

Workspace-level release history. Each entry coordinates the state of
the member crates at a point in time. For per-crate detail, see:

- [`patient-administration-system-with-rust/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md)
- [`patient-administration-system-frontend/CHANGELOG.md`](patient-administration-system-frontend/CHANGELOG.md)
- [`patient-administration-system-ui-with-svelte/CHANGELOG.md`](patient-administration-system-ui-with-svelte/CHANGELOG.md)

## 2027-01-01 - Release 0.60.0 (REL-15)

- **Release 0.60.0 (REL-15):** server, domain and HL7 v2 crates `0.60.0`, migrations crate `0.9.0` (migrations 108 to 114). **Before upgrading,** read the breaking changes in the [server's changelog](patient-administration-system-with-rust/CHANGELOG.md). It also holds the two sections that follow: fixes from the audit of 2026-12-31, and arm64 release images.
- **Not done:** no container image and no GitHub release, for this version or for 0.58.0 and 0.59.0. They need the signing key and the separately managed trust list (REL-13).

### Fixes from the audit of 2026-12-31 (FND)

- Four faults are fixed in the server: a patient in a bed could be deleted, an unknown patient number in a stay message created a person, a move during a reminder run lost the new date's reminders, and messages in a batch were not checked one by one (FR-265, FR-287 to FR-289). See the [server's changelog](patient-administration-system-with-rust/CHANGELOG.md) for a permission that integrations may need.
- Twelve more findings are fixed, five of them about access and sign-in. **Three can stop something that works today:** `ADT^A23` no longer deletes a person, the HL7 listener needs to know its senders, and `/api/admin/*` needs an administrator. Read the [server's changelog](patient-administration-system-with-rust/CHANGELOG.md) and the [UI's](patient-administration-system-ui-with-svelte/CHANGELOG.md) before upgrading. Apply migration 112.
- Eighteen more findings are fixed, about merges, consent, HL7 messages, event delivery and stopping the server. **Two can stop something that works today:** the old webhook signature is gone, and standby offers need `PAS_LINK_BASE_URL`. Apply migration 113.
- The other findings of the audits of 25 and 31 December are fixed. **Five more things can stop what works today:** a misspelt message or transport provider, a country code such as `+44`, an unreadable `RUST_LOG` or an unreadable session length stops the server or the UI at start, and the disclosure list gives at most 500. Apply migration 114, and load the deprivation lookup again if you do not use five bands.
- The docs job now checks that every audit finding has a task, that the files and settings the guides name exist and are complete, and that the upgrade order names each migration that needs the server stopped (NFR-58).
- **Not done / not verified:** the weekly load and mutation jobs have not run since they were changed.
- The browser tests that read tomorrow's appointment in the agenda no longer fail on the last day of a month.

### arm64 release images (REL-14)

- The browser job checks Valkey readiness and restores its demo Keycloak database to prove sign-in survives recovery (DEP-18, OPS-8). Valkey now has writable storage for its append-only log on the read-only stack.
- CI reuses verified PostgreSQL and Debian image data from the Actions cache (OPS-11). A cold cache still requires Public ECR.
- Release verification and weekly rescans reject renamed archives and mismatched platforms, including a valid signed bundle supplied for a different target (REL-14).
- The release workflow builds, starts, scans and publishes both images for `linux/arm64` as well as `linux/amd64`, each on a runner of its own architecture. One job signs both and publishes a tag that serves both.
- The signed archives are now named per architecture (`pas-server-amd64-X.Y.Z.oci.tar`, `pas-server-arm64-X.Y.Z.oci.tar`, and the same for the UI). The weekly rescan reads those names, so it needs a release made by this workflow.
- The offline transfer drill saves its test PostgreSQL image under a local name. `podman load` refused the archive saved by digest, which had left `main` red since 27 December.
- **Not done / not verified:** no release has been tagged with this workflow. Publishing was tried only against a local registry with stand-in images.

## 2026-12-27 - Release 0.59.0 (REL-13)

- The server, domain and HL7 v2 crates move to `0.59.0` and migrations to `0.8.0`. This includes the unpublished 0.58.0 work and dependency refresh DEP-14.

- Apply migration 107 and repeat both no-show reviews. Publishing requires a separately managed allowed-signers list. See [deployment](operations/deployment.md) and the [runbook](operations/runbook.md).
- Correct patient contact, merge, staff support and historical reporting behaviour. Both demo-only mobile projects now test paginated HTTP sources. Harden load, mutation, container, dashboard and generated status checks.

## 2026-12-19 - Specify test and local CI optimizations (TO)

- **Test and local CI optimization specification ([`spec/tests/optimizations/index.md`](spec/tests/optimizations/index.md)):** added the normative `TO-*` specification covering [`scripts/ci-local.sh`](scripts/ci-local.sh) dual modes (`--smoke`, `--changed`, `--quick`, and classic isolated worktree + scratch Postgres + `check_clock`), environment knobs (`PAS_CI_ONLY`, `PAS_SMOKE_SCRIPT_TESTS`, `PAS_CI_ALLOW_SKIP`, `PAS_CI_KEEP_CACHE`, `PAS_PRE_PUSH_MODE`), crate/profile/lint boundaries (`kache` stripping without `CC` invalidation, `[workspace.lints]` + `just rca`, `[profile.dev.package."*"] debug = false`, folded `tests/main.rs`), unconditional GitHub CI (`ci-ok` + `check-ci-entry-points.py`), `TST-4` database runner findings and `just rust-db-fresh`, UI Vitest `node` opt-in (26 of 28 files), the 20-entry external-read census in [`scripts/ci-changes-test.sh`](scripts/ci-changes-test.sh), 4-mirror SHA-256 `pre-push` stamp deduplication, and observed slice timings (`docs` 1.40 s, `rust` 6.47 s / 984 lib tests, `ui` 7.71 s, `--changed` 37.71 s, `--smoke` 56.01 s). Linked from [`spec/index.md`](spec/index.md), [`spec/11-testing-strategy.md`](spec/11-testing-strategy.md), and [`scripts/generate-llms.py`](scripts/generate-llms.py).
- **Not done / not verified:** documentation and index metadata update only; Rust, PostgreSQL (`rust-db` / `just rust-db-fresh`), UI unit/build/Playwright e2e, mobile, FHIR validator, container, and live 4-mirror `git push` suites were not re-run in this change (verified via `just docs-scripts` and `PAS_CI_ONLY=docs sh scripts/ci-local.sh --smoke`).

## Unreleased

## 2026-12-26 - Release 0.58.0 (REL-12)

- **Release 0.58.0 (REL-12):** server, domain and HL7 v2 crates `0.58.0`; migrations crate `0.7.1` (`DATABASE_URL_FILE` secret-mount support and updated `axa`/`tokio` dependencies; no new SQL migration).
- **Rootless Podman `FROM scratch` OCI containerization (`NFR-52`, `OPS-10`):** both server and UI images build with rootless Podman into non-root (`10001:10001`) `FROM scratch` OCI archives with embedded CycloneDX SBOMs, `<NAME>_FILE` secret mounts across server, migrations and UI, shell-less built-in health probes (`pas --healthcheck`, `container-server.mjs --healthcheck`), Trivy vulnerability scanning (`trivy.yaml`, `.github/workflows/container-scan.yml`), SLSA v1.0 provenance, Ed25519 container signing (`scripts/container-release.py`), a self-hosted zot registry recipe (`podman/zot/`), a PGDG Postgres alternative (`podman/postgres/`), a shared base recipe (`podman/base/`), dependency inventory (`podman/dependencies.json`, `governance/container-dependencies.md`), and a 4-step independence test suite (`scripts/test-container-independence.sh`).
- **Minimum supported Rust version raised to `1.99`** for the server, load and frontend crates to adopt `axa 0.31.0` and `axa-test 0.22.0` (`domain`, `hl7v2` and `migrations` remain `1.98`).
- **Dependencies (`DEP-13`):** updated `er7` to `0.8.0`, `axa` to `0.31.0` (with `axa-request-rate-limit 0.3.9`, `axa-cursor-pagination 0.1.7`, `axa-postgres-sqlx 0.2.5`, `axa-environment 0.2.2`, `axa-problem 0.2.2`), 25 compatible Cargo lockfile crates, UI packages (`@lilydesignsystem/*`, `@sveltia/i18n 1.6.1`, `vite 8.4.6`), `taiki-e/install-action` (`v2.91.10`), and `softprops/action-gh-release` (`v3.1.1`). `fhir 5.1.1` was deferred due to a `libsqlite3-sys` conflict with `sqlx-sqlite 0.9.1`, and `typescript 7.1.2` was deferred pending `openapi-typescript` compatibility.

## 2026-12-25 - Release 0.57.1 (REL-11)

- **Release 0.57.1 (REL-11):** server, domain and HL7 v2 crates `0.57.1`. No migration, so the migrations crate stays at `0.7.0`. **Upgrade from 0.57.0 or earlier if your person-service answers in bare JSON** (its changes after 0.6.0): those versions of the PAS cannot work with it.

- **Safety fix, the PAS works with the current person-service** (FND-144, NAME-2, WPAS-26, FR-284, H-07). person-service changed how it answers, and requires fields that the PAS did not send, so no patient could be registered, found, changed or merged through it. No test showed it, because each used a stand-in. The PAS now reads its current answers and the old ones, and sends what it requires; so for worker-service, whose code was read but which was not run. A test makes, finds, changes and merges a person against a running person-service. Audit entries from it now say which fields changed, without their values. **Not built:** FHIR writes of a patient (FND-145), and bulk export and import (FND-146), do not work with it; a patient with one name is refused by it; a search does not find a usual name that is not a given name, such as Bob for Robert (NAME-5).

- **Safety fix, an initial does not replace a middle name** (NAME-4, FR-283, H-07). An HL7 v2 update that said "James R" for James Robert Smith replaced Robert with R. An initial that agrees with a name held now changes nothing, and a different one is still a correction.

- The "Goes by" heading reads better in Italian, Japanese, Russian and `hi-np` (FR-283). It is still a first draft in every language but English, and needs a fluent reader for each (FND-114).

## 2026-12-25 - Release 0.57.0 (REL-10)

- **Release 0.57.0 (REL-10):** server, domain and HL7 v2 crates `0.57.0`, migrations crate `0.7.0` (migrations 105 and 106). **Before upgrading,** stop the server before migration 105 runs, and read the notes marked "When upgrading" below, first of all if you write your own message templates or exchange HL7 v2 messages.
- HL7 scheduling preserves partial minutes in both directions (FND-138). The server builds with the Swagger UI archive in its locked dependencies (FND-140).
- Rust coverage shows how many more lines each crate needs to reach 99%. Vitest checks 99% of lines across the UI and retains the server library thresholds. Playwright reports separately (FND-141).
- **Middle names, and people who go by one** (FR-283, FR-249, NFR-26). In some regions it is common to have a first given name, a middle name or names and a last family name, and to go by the middle name. When the person record holds the name someone goes by (another name marked `usual`), messages greet them by it, and staff see it beside the whole name. FHIR and HL7 v2 carry both, in and out. An HL7 v2 message now has every middle name, where it had only the first of them, and an update that gives only some of a person's given names, such as "Robert" for James Robert Smith, no longer removes the others. **When upgrading:** in your own templates `patient.name.given` is now the name the person goes by; use `patient.name.given_names[0]` for the first name as recorded. A receiver of HL7 v2 may get a second repetition in PID-5, of type `D`, and FHIR names now carry `use`. **Not done:** names are entered in person-service, not here; it was not tested against a live one. The new column heading in the UI is a first draft in every language but English.

- **Safety fix, late messages about appointments, and an outpatient's discharge undone** (FND-142, FND-143, H-07, H-11). (1) An HL7 v2 message about an appointment that had waited, or was sent again, described the appointment as it was when sent, so a booking could arrive with the time or status of a later move or cancellation. It now describes the appointment as it was when that happened. (2) Undoing the discharge of a patient who had been made an outpatient put them back in the bed they had as an inpatient. The visit is now open again with no bed. **When upgrading:** migration 106 adds two columns. Messages already waiting have no copy of the appointment, so they describe it as it is now, with a status that fits the message. **Not done:** messages already sent are not corrected, and patients already put back in a bed this way are not looked for.

- **Safety fix, beds and the messages about them** (FND-133 to FND-137 and FND-139, H-07; the audit of 2026-12-25). (1) A patient made an outpatient and admitted again could be moved or discharged from their new bed by acting on the earlier admission, and showed twice on the ward. An earlier admission is refused now, with `409`. (2) An HL7 v2 message that had waited described the visit as it was when sent: an admission could carry a discharge time, and a discharge none. It now describes the visit as it was. (3) When two movements had one time, undoing a discharge or a transfer could give back the wrong bed. (4) A discharge time sent without a `content-type`, and a FHIR `actualPeriod` that is not an object, were dropped and the stay recorded as now; both are refused. (5) Looking up when a bed was last left no longer reads every stay ever recorded. **When upgrading:** migration 105. Stop the server before it runs: the version before it cannot admit or move a patient once it has. A client that posts JSON with no `content-type` to a route whose body is optional gets a `415`. **Not done:** stays already ended or put back in the wrong bed are not looked for, and messages already sent are not corrected.

- **A stay can be entered late, with its own times** (FND-131, FR-282). An admission, a transfer or a discharge that staff recorded after it happened was saved as happening at that moment. The staff admission form now has a time, on the clinic's clock; the REST routes take `admitted_at`, `transferred_at` and `discharged_at`; and a FHIR Bundle's `Encounter` is read with its `actualPeriod.start`. Left out, it is now. A time that cannot be right is refused, with the reason. **When upgrading:** a FHIR client that already sends `actualPeriod.start` with an admission will have it used, and refused if it cannot be right; it was ignored.

- **Safety fix, "UNKNOWN" is not a hospital number** (FND-132, FR-257, FR-259, H-23). An HL7 v2 message with a word such as `UNKNOWN` or `N/A`, zeros only or a sign for the patient's number (PID-3) was matched to whoever was first sent with it, unless both dates of birth were known and differed. It is now refused with an AE, as a message with no number is, and so is a merge that names one (MRG-1). In an appointment's id (SCH-1) it is read as none, where it stopped every other booking sent with it. **When upgrading:** a site whose emergency department sends such a word for people not yet identified must give each a number of their own. **Not done / not verified:** the words are English only, records already mixed are not looked for, no real sender has been tried, and 0.56.0 has the fault.

## 2026-12-24 - Release 0.56.0 (REL-9)

- **Release 0.56.0 (REL-9):** server, domain and HL7 v2 crates `0.56.0`. The migrations crate stays at `0.6.0`: there is no new migration.
- **A stay told late by HL7 v2 has the times it happened at** (FND-130, FR-281). An admission, transfer, discharge or registration was recorded as happening when its message arrived, whatever PV1-44, PV1-45 or EVN-6 said, so messages that had waited gave wrong lengths of stay and bed histories. A time that cannot be right is not used, and the acknowledgement then says `time=received`. **When upgrading:** check that systems which send ADT messages with no offset use the time zone in `PAS_TIMEZONE`: their times are used now. Stays already recorded are not changed.

## 2026-12-24 - Release 0.55.0 (REL-8)

- **Release 0.55.0 (REL-8):** server, domain and HL7 v2 crates `0.55.0`. The migrations crate stays at `0.6.0`: there is no new migration. **Before upgrading,** read the notes marked "When upgrading" below, first of all if another system sends bookings, patients or staff over HL7 v2.
- **A reply is understood however its accents are sent** (FND-125, FR-45). Some keyboards send "â" as two characters. The word was then cut in two, so the patient was asked again instead of answered.
- **A visit sent with a length of 0 no longer takes no time** (FND-126, FR-265). An HL7 v2 booking or move with 0 in SCH-9 was not seen to overlap another visit, and freed the clinician's slot. 0 now means that the length is not stated: a new visit takes 30 minutes and a moved one keeps its own. **When upgrading:** visits already stored with no length are not changed.
- **A visit's length is read in the unit its sender uses** (FND-127, FR-265). An hour sent as HL7 v2 writes it (`1` and `h^hour^ISO+`) was read as one minute, seconds were read as minutes, and `45.0` became 30 minutes. With no length in the message, the end in SCH-11 is used. **When upgrading:** check visits that came from a system that sends lengths in hours, seconds or decimals: those already stored are not changed.
- **HL7 v2 fields made of parts are read by their parts** (FND-128, FR-280). A telephone number sent as `^PRN^PH^^44^1632^960001` was stored with its carets in place of the home number, and a fax, email or emergency number could be stored as the patient's telephone. Coded reasons, sexes, staff ids and master file names, surnames and streets in parts, our own id with its issuer, and charges as `25.00&GBP^UP` are read too. **When upgrading:** in person-service, look for telephone numbers and names that hold `^` or `&`, and in worker-service for staff ids that hold `^`: correct those ids before the next staff file, or its changes to those staff are refused.
- **A fax, a pager or a web address is not sent as the patient's telephone** in HL7 v2 (FND-129, FR-250).
- **Removed** from the server crate: `RequireBearerToken` and `require_bearer`, an old check of the shared token that no server used. `UserAuth` checks it, as before.
- **Every rule of the domain crate is in the weekly mutation run** (QUAL-18). It took lists of files, and the no-show score was in none of them. The 29 mutants that survived the last unread files have a test each, or the code that could not change anything is gone.
- **Svelte's deprecated `use:` and `{@const}` are gone from the UI** (DEP-12), `pnpm run check` fails on a warning, and a test now fails if a patient's reply or offer page loads again to answer a tap.
- **Who may call the API, moving an appointment, and the whole HL7 v2 crate are in the weekly mutation run too** (QUAL-18). The first run on GitHub with the whole domain crate found no fault, and tests that were missing: the no-show score was never checked as a number, and nothing checked that a credential for one integration is refused at every other one's endpoints.

## 2026-12-23 - Release 0.54.0 (REL-7)

- **Release 0.54.0 (REL-7):** server, domain and HL7 v2 crates `0.54.0`, migrations crate `0.6.0` (migrations 91 to 104). The fixes of the audit of 2026-12-22 ([`docs/audits/2026-12-22.md`](docs/audits/2026-12-22.md)). **Before upgrading,** read the notes marked "On upgrade", "When upgrading", "Breaking" and "Changed" below: migrations 91 and 102 look at the rows you have, some HL7 v2 messages that were accepted are now refused, and API clients should be generated again.
- **Dependencies (DEP-11):** Rust packages to the newest that are two days old (`tokio` 1.55, `axa` 0.27.1, `fhir-r5` 4.2.8, `er7` 0.5.4 and others); in the web UI `svelte` 5.63, `@sveltejs/kit` 3.7 and four Lily components; `taiki-e/install-action` 2.91.3 (pull request 57).

- **A limit in characters counts characters, in every script** (FND-120, NFR-26). The limits on a referral's reason, service and outside reference, a contact's name, a standby or follow-up service, a message template's name, receipts, message ids and a few more were counted in bytes, so text in Greek, Hindi or Japanese was refused as too long at a half or a third of the length allowed in English. **When upgrading:** the PAS now accepts longer text in those scripts than it did, up to the limit the API always stated.
- **Security fix, subscriptions (FND-121).** A subscriber's address could carry a private IPv4 address inside an IPv6 one (NAT64 `64:ff9b::/96`, 6to4 `2002::/16`); on a network that translates those, the PAS could be made to post to a private machine. Such an address is refused now, as are `240.0.0.0/4`, `::/96`, `64:ff9b:1::/48`, Teredo and the IPv6 documentation range. **When upgrading:** a subscription to such an address stops being delivered, and its deliveries fail with the reason.
- **A printed letter's address names the country** (FND-124, FR-111). The export for the mail house, and the address sent to a transport provider, left the country out even when the record had it, so a letter to another country could not arrive. It is the last part of the line, as the record writes it (a code such as `FR` stays a code).
- **An amount of money is held exactly or refused** (FND-123, FR-272). A charge or payment with more decimal places than its currency has (`10.999` pounds, half a yen) was stored as sent, and one of more than 28 digits was rounded without a word. Both are now refused, by REST and by HL7 v2. Ending zeros do not count. Amounts already stored are not changed. The rules of every such figure are now written down in [`spec/figures.md`](spec/figures.md).
- **Three figures corrected while the arithmetic rules were tightened** (RCA-1, FR-136, FR-159). The share of invoiced money collected added pounds to euros when a period held both: it now shows no figure then, and the database divides exact amounts. The no-show fairness audit showed the score that begins the top tenth even for a handful of people, of whom it is one person's own: `top_tenth_cutoff` is `null` below `k` appointments, as `overall` is (**regenerate a client made from `spec/openapi.json`**). The clinic capacity report for a window under one second answered `null` where a number belongs. Every crate now refuses a number whose type is guessed, a division that drops its remainder without saying so, and arithmetic on floats without a reason.
- **More of the business rules are in the domain crate** (QUAL-52): the analytics feed's, contact details', follow-up delay's, session templates', patient-initiated follow-up's, rebooking's, reasonable adjustments', record retention's, absences', support flags', delivery receipts', the activity report's, subscriptions', the work queue's views', inbound texts', wording experiments', follow-up tasks', merged contact profiles', ward occupancy's, appointment proposals' and the FHIR audit export's. No route, answer or import path changed. **A release must publish the domain crate before the server's.**
- **The health check is not green when the database cannot be read** (FND-119, NFR-34). With a database that answered and whose tables could not be read (a restore or a migration that did not finish, a permission taken away), `GET /api/health` said `ok`. It says `degraded`, with `database: unreadable`, a new value beside `ok` and `unreachable`.
- **An HL7 answer keeps what matters within its 80 characters** (FND-118, FR-272, NFR-31). A staff file that stops part-way is answered with how many entries were applied first and the reason after (`1 of 40 entries applied, send only the rest; …`), where a long reason used to push the number out. A word that does not fit whole, such as a second id, is left out instead of being cut in half. **When upgrading:** a receiver that reads the text of MSA-3 sees the new order.
- **A visit booked by another system is kept when it overlaps, and says where and with whom** (WPAS-27, FR-279). An `SIU^S12` or `S13` that carries the sender's own id was refused when the patient had another visit at that time, so staff never saw it. It is now kept, acknowledged with `overlap=kept`, and becomes a work item for a person to settle. The place (AIL-3) and clinician (AIP-3) are kept as text on the appointment (`place`, `clinician_name`) and reminder templates can use them. **When upgrading:** migration 104 adds two columns; a sender that relied on the refusal must now read the acknowledgement; a client made from `spec/openapi.json` sees two new optional fields. A place or clinician longer than 250 characters is refused.
- **Staff can always write in the provider's own record, whatever the patient has refused** (FR-278). This was already so; it is now a stated rule with a test that calls every write route for patients who have refused disclosure and every other consent. **It does not stop the PAS sending** what was written to the systems a deployment connects: that is not built, and open question 32 says who must decide it.
- **A page on the duties and rights of patients and providers over a health record** ([`docs/duties-and-rights/`](docs/duties-and-rights/index.md)): 71 countries and territories, with sources by region, copied from the sibling Electronic Patient Record project, and a section on what it means for a patient administration system. New open question 32. No code changes. **Not legal advice:** read in one day by automated readers, with machine-made translations; no lawyer, privacy officer or patient has read it, and some places are thin.
- **`pas-migrate fresh` works again** (FND-69, NFR-48). It had failed since migration 82, because it left the database's functions behind.
- **The web UI's container ends by itself when it is asked to stop** (NFR-51), after the requests under way. It ignored `SIGTERM`, so each stop took until the container runtime killed it.
- **Test coverage has a floor** (FND-69). CI fails when the Rust tests run a smaller share of the code than `coverage_floor` in the justfile, and reports how much of the web UI the browser tests run. **Removed** from the server crate: `AppointmentRepository::set_status_and_reason`, which nothing called and which changed an appointment without an audit row.
- **`tasks.md` holds open work only** (FND-72). Finished tasks are in `tasks-done.md`.
- **Privacy fix, the request log** (FND-97, NFR-33). It holds the pattern of the route (`/api/appointments/{id}`), not the address: a name or a record number that a caller put where an id belongs was written to the log. **When upgrading:** a search of the logs for part of an address must look for the pattern.
- **Tests that checked little now check what they say** (FND-91, FND-95, FND-97, FND-100). The hostile-input test makes and drops its own database; `PAS_CHAOS_ANY_DB` is no longer read.
- **Errors from the FHIR routes always have the FHIR form, and a batch of replies no longer shows a database error** (FND-91, NFR-18). A malformed id or body under `/fhir` is answered with an `OperationOutcome`; it was plain text. `spec/openapi.json` lists query parameters as query parameters: 99 were listed as part of the path, so a client made from it could not send them.
- **An HL7 merge that failed on our side can be sent again** (FND-117, FR-257; migration 103). Person-service had merged the two by then, so the retired number was found nowhere and the message was refused for good.
- **The iPhone app lays out Arabic and Urdu right to left** (FND-112).
- **Translations that said something else are corrected** (FND-114), and each language speaks to people in one form. Danish pages now say "du", as the text messages do. A fluent speaker has still to read them; `governance/translation-review.md` lists what to read first.
- **The operator pages say who looked, and never do a thing twice by accident** (FND-94, FND-96, FND-98, FR-277). A page that shows a person has the PAS record it first (new: `POST /api/audit/reads`) and shows nobody when that fails. `PAS_DASHBOARD_USER_HEADER` names the header in which the sign-in proxy puts the person. **When upgrading:** the operator pages need `PAS_API_URL` and a token that may write, for reading too. A form whose answer was lost says so, and asking again does it once.
- **A request with an `Idempotency-Key` goes on when its caller stops waiting** (FND-96). It was stopped, and the key answered `409` for a day.
- **Pages speak the reader's language all the way through** (FND-52, FND-53, FND-54, FND-55, FND-56, FND-111, FR-276). Statuses, history entries, reasons and report groups are words, not codes such as `no_show`. A reply link opens with an old session cookie. The Android app shows dates in all 21 languages and finds its Indonesian words. The 86 new strings are first drafts in every language but English.
- **Pages do not mislead when something is missing or wrong** (FND-36, FND-38, FND-39, FND-92, FND-93, FR-275). Cancelled and missed visits say so in words, a patient search that stops short says so, times are on the clinic's clock, and the operator pages say when the patient list cannot be read. **When upgrading:** set `PAS_TIMEZONE` for the operator pages too; without it they show UTC and say so.
- **A short fault at the sign-in service signs nobody out, and a role taken away is gone at the next refresh** (FND-40, FND-41, NFR-50).
- **The database refuses what the code should never write** (FND-104, FND-105, FND-106, FR-274, migration 102). A rule that asks for a named person refuses a missing one, 24 state columns take only known words, and wards, rooms, beds, slots, stays, bills and clock events need a parent that exists. **Changed:** a request that names an unknown parent is answered 400, not accepted; `DELETE /fhir/Schedule/{id}` is answered 409 while the schedule has slots. **When upgrading:** older rows that break a rule stay as they are, and `pas-migrate` prints a warning that names the rule; see `operations/runbook.md`.
- **`pas-migrate` cannot empty a real database by mistake** (FND-43, FND-65, NFR-48). **Changed:** `down` undoes one migration, not all (`down all` does that). Outside development, `down` and `fresh` are refused unless `--database NAME` names the database. The server image carries `pas-migrate`, and `compose.yml` runs it.
- **Repeated work does not grow with the history** (FND-42, FND-44, FND-63, NFR-49, migration 101). Subscriptions read only new events, the dashboard reads the waiting list once in ten seconds and shows the 20 longest breaches, and forty indexes are added. **When upgrading:** each table is locked for writing while its index is built.
- **Operations** (FND-61, FND-64, FND-66, FND-67, FND-68). Every setting is in the deployment guide. Stopping waits 30 seconds for all jobs together, not for each. The runbook's ladder alert uses the label that the server writes. A release waits for CI in one place.
- **List validation keeps patients who should stay** (FND-80, FND-81, FND-82, FND-83, FR-171 to FR-174, migration 100). A patient nobody asked is listed as `ask_due` and is sent the letter only with a `not_asked_reason`. An answer recorded outside the campaign counts in it. A patient with an open suspicion is not selected and not removed. Nobody is removed once their clock has stopped, and undoing a removal puts a paused clock back to paused.
- **Interpreters to cancel** (FND-109, FR-182, migration 99). `GET /api/interpreter-requests/to-cancel` lists interpreters who were booked and are not needed any more, and `POST /api/interpreter-requests/to-cancel/{id}/done` marks one as cancelled. There is no staff page for it yet.
- **Booking rules that hold when two people act at once** (FND-62, FND-101, FND-102, FND-107, FR-65, FR-183, FR-187, FR-272). Choosing a time, holding a proposed slot and booking no longer block each other. A booked one-to-one appointment cannot be turned into a group session. A patient gets one open account. A second grant to the same proxy is refused with `409`: withdraw the first.
- **No ride for a visit by phone or video** (FND-108, FR-84). Turning a visit into one cancels its ride.
- **What belongs to an appointment follows it** (FND-15, FND-21, FND-23, FND-88, FND-89, FR-67, FR-88, FR-108, FR-182, FR-220). Cancelling a series cancels each visit to come as a single one is, with its own notice, event and ride, and leaves past visits alone. A referral and its waiting-list entry are booked together and go back together on a cancel or a miss. A suspicion recorded while the patient is booked keeps its priority. An interpreting need recorded after booking makes the requests. A phone or video visit stays one when it is moved, or a person rings the patient (migration 98 adds the reason `in_person_again`).
- **Rides are not lost** (FND-85, FR-84, FR-87, FR-235). A job every five minutes finishes requests and cancellations that were cut off. **After upgrading** it also asks for a ride for each confirmed appointment to come of an eligible, consenting patient that has none. `GET /api/transport/not-booked` lists those too, with two new values of `status` (`requested`, `not_asked`), and `booking_id` can be `null`. A provider's interface must treat a repeated `reference` as the same ride.
- **A system polling for changes misses no row when another is edited** (FND-24, TSC-6). **Breaking:** the FHIR searches by `_lastUpdated` refuse `_offset`, and a REST cursor made before the upgrade is refused with `updated_since`. Follow the `next` link as it is given.
- **No change is kept without its audit row (FND-28).** Every change a call makes is written in one transaction with its audit row, and is refused if that row cannot be written. These now have a row and had none: the outcome of a staff call, an offer turned down or missed, a STOP or START held against a number, a text received, a tolerance alert raised or cleared, and a request to recalculate the no-show scores. A deprivation lookup is loaded whole or not at all. A test calls every route that changes something, so a new one cannot be left out.

- **Privacy fix, the record of who read what (FR-190, FR-196; FND-31, FND-37).** Standby, the attendees of a slot, a ward's overview and other answers that name people below the first level wrote no read-audit row. Any answer with a `person_id` in it now does. Pointing at a link in the web pages no longer loads, and records a read of, a record nobody opened.
- **Privacy fix, the subject access export (FR-238; FND-29).** It gave out the token hash of a slot offer and left out opt-outs held against a phone number, reminder steps, print batches, freed slots and the audit of the person's appointments and letters. It now fails, rather than leave opt-outs out, when person-service cannot be reached. **Exports already given may be incomplete.**
- **Privacy fix, disclosures (FR-239; FND-110).** An address sent to a transport provider that then refused the ride is listed.
- **Security fix, logs and errors (NFR-14, NFR-18, NFR-33; FND-33, FND-34, FND-32).** A failed search logged the patient's name or number when person-service was down. The webhook address was logged and stored with any token in it. FHIR answers gave out database error text. **For operators:** if your webhook address holds a token, change it, because older logs have it.
- **Security fix, sign-in and webhooks (NFR-16; FND-48, FND-49, FND-51).** A token whose subject is not plain ASCII let the caller choose the name in the audit log. A `HEAD` request skipped the administrator check. Webhooks no longer follow redirects.

- **Fix, reminders are not lost or sent twice (FR-273, NFR-19; FND-18, FND-20, FND-46, FND-45).** A step of the reminder ladder that failed for a passing reason (person-service or a carrier down) was never tried again; it now stays due and is retried. A job that ran for more than 15 minutes could run on two servers and text patients twice; it now keeps its lease, and only one run at a time can message a patient about an appointment. After a bounce the next channel is used, not the same one. **On upgrade,** migration 96 builds two indexes on the tables of letters and replies, which are locked for writing while it runs.
- **Fix, freed slots (FR-96; FND-19).** A slot freed while messages were paused was never offered to the waiting patients. It is offered on the next pass.
- **Fix, languages (FR-54, FR-129; FND-90, FND-113, FND-47).** The link in a message opens in the message's language, not the phone's. With two regional versions of a message (`zh-CN`, `zh-TW`) each patient gets their own. Stopping a wording experiment no longer changes the wording for appointments already in it.
- **Fix, quiet hours (NFR-15; FND-99).** The function every message passes now refuses an automatic text in quiet hours, so a new job cannot forget them.

- **Fix, names and addresses in HL7 v2 (FR-271; FND-25, FND-27).** A name or address sent twice was joined into one, so `Jones^Ann~Smith^Ann` was stored with the first name `Ann~Smith`. Letters in older character sets were replaced with `�`. The legal name and home address are now used, and MSH-18 is read. **For HL7 v2 senders:** a message that is not UTF-8 must say its set in MSH-18 (`8859/1`), or it is answered with an AE. **On upgrade,** names stored earlier are not corrected; look for `~` and `�` in the names in person-service.
- **Fix, HL7 v2 charges and staff files (FR-272; FND-58, FND-59, FND-57).** A `DFT^P03` charge must not be negative and must be in the account's currency, as by REST. A staff file with a bad entry is refused whole. Two invoices made at the same moment can no longer take the same charge.

- **Safety fix, merging two records of one patient (FR-270; FND-78, FND-77, FND-103).** "Letter only", an interpreter or large print on the retired record was lost when the other record had a profile too, so a patient who must only get letters could be texted. The needs of both are now kept, and what differed is listed for a person to review. A merge no longer fails when both records hold the same insurance policy. A refusal of surveys, and a clinician's absences, now move too. **On upgrade,** send again any merge that failed. Profiles left behind by earlier merges are not moved; find them with `SELECT p.person_id FROM patient_communication_profiles p JOIN audit_log a ON a.entity_id = p.person_id AND a.action = 'upstream_person_merged'`.
- **Fix, a second request for a phone call (FR-58, FR-214; FND-79).** After staff closed a call, the same patient asking again for the same appointment was told someone would phone, and no call was made. Migration 95 allows one open call for each reason, and a new one after that.
- **Security fix, merge webhooks (FND-50).** The event id is read from the signed body only. **Senders** that put it in `X-Upstream-Event-Id` must put it in the body as `event_id`.
- **Fix, the no-show call list (FR-134; FND-30).** Calls left open for past or cancelled appointments no longer take the place of patients who can still be phoned.

- **Safety fix, urgent visits with no slot (FR-58, FR-71; FND-73, H-05).** A missed visit in a series, or one booked by HL7 v2, never got its follow-up call, and the patient's own cancel was applied without one, even on a service listed as urgent. The appointment now keeps its service. Where the service is not known it is treated as listed. **For HL7 v2 senders:** put the service in AIS-3, written as in the follow-up policy. Migration 94 fills in visits in a series; an earlier booking by message has no service, and so counts as not known.
- **Fix, changes at the same moment (NFR-27; FND-12).** An `SIU^S14`, a cancel, a rebook, or a fall back from video to phone could undo a cancellation saved at the same moment, and leave the patient booked in a slot someone else could take. An S14 with no reason no longer removes the reason.
- **Fix, appointment series (FR-268; FND-9, FND-17).** A weekly or fortnightly series could lose or shift visits at new year, and every series moved by an hour when the clocks changed. **On upgrade,** check series made before this that run past a new year or a clock change: `SELECT series_id, count(*), min(start_datetime), max(start_datetime) FROM appointments WHERE series_id IS NOT NULL AND status = 'booked' AND start_datetime > now() GROUP BY series_id`.

- **Safety fix, slots of someone who is away (FR-267; FND-11).** When a patient was moved out of a clinic because the clinician was away, the slot went back on offer, and a template could make new slots inside the absence. They are now closed until the absence is withdrawn. Migration 93 closes any that are open today. **On upgrade:** if a slot is meant to be used although its clinician is recorded as away, withdraw the absence or record it in parts.
- **Fix, group sessions (FR-183; FND-10).** Nobody could be cancelled, marked missed or moved from a session that still had places.
- **Fix, who changed an opt-out (NFR-1, NFR-25; FND-13).** Adding or lifting a patient's opt-out, and marking an inbound text as handled, left no audit row. Both now need a signed-in person and are recorded. **For API callers:** a call with nobody named (`X-User-Id`, or a token) gets `400`.
- **Fix, the record of who read what (FR-190; FND-14).** A read with the patient's id percent-encoded in the path was not recorded.

- **Safety fix, STOP (FR-49; FND-8).** A patient who texted STOP was still sent messages if person-service held the number as `07700 900123` and we could not tell who had texted. STOP now holds however the number is written. Set `PAS_DEFAULT_COUNTRY_CODE` for an exact match.
- **Fix, the street in letters, rides and HL7 v2 (FR-85, FR-111; FND-74, FND-60).** Printed letters, ride requests and PID-11 left out the street when the record held it as `line1`, as person-service does. It is now there, an address marked old is never used, and a letter with no street is skipped and counted instead of printed. **Check letters printed before this:** their addresses may have had only a town and a postcode.

- **Safety fix, appointments moved by HL7 v2 (FR-265, FR-42, FR-86; FND-7, FND-16, FND-87).** After an `SIU^S13` the appointment still showed as confirmed, the patient was told nothing, reminders already sent for the old time were not sent for the new one, the old slot stayed taken, and the interpreter and the ride stayed booked for the old time. All of that now follows the move, and the patient gets a new message, `appointment_moved`: **check its wording before you switch reminders on; the languages other than English are first drafts.** **Senders:** a move to a time the clinic cannot take is now refused with an `AE`. Adds migration 92.
- **Clearer refusal:** cancelling a discharge that never happened now says so.
- **Fix, HL7 v2 times (FR-264; FND-2, FND-116).** A time with no offset was read as UTC, so a summer appointment was stored an hour late in Great Britain, and further out elsewhere. It is now local time, in `PAS_TIMEZONE`. Every time sent now carries its offset (`20270701093000+0100`), and an appointment's start and end are in the fourth and fifth parts of SCH-11. **On upgrade:** check with each HL7 v2 sender which it sends. One that already sends UTC must add `+0000`. Times stored earlier from messages with no offset are not changed: compare future appointments and recent charges with the sending system. **Receivers** must accept the offset.
- **Fix, HL7 v2 transfers (NFR-32; FND-1, FND-6).** No transfer (`ADT^A02`) was ever sent: every one went to the dead-letter list. A discharge left without its bed, and could be sent before its own admission. All events of a stay now carry the same ids and are delivered in order. **For receivers:** PV1-3 now carries the ward, room, bed and facility, not the bed alone, and an A02 has the earlier location in PV1-6. **After upgrading,** look for old `EncounterTransferred` dead letters: they cannot be replayed, so skip them once the receiver's bed is put right.
- **Safety fix, one patient in one bed (FR-262, FR-263, FR-266; FND-3, FND-4, FND-5; H-07).** A patient could be admitted twice and hold two beds; an HL7 v2 message could put a patient in a bed of the same code on another ward; closing an occupied bed blocked the discharge; and staff could mark an occupied bed free. All four are refused or handled now. **On upgrade:** migration 91 stops, and lists them, if one bed has two patients or one stay has two beds: transfer or discharge the wrong one and run it again. **HL7 v2 senders:** the ward, room and facility in PV1-3 must now match the PAS's own codes, or be left empty.
- **Fix, the end of a stay (FR-269; FND-26, FND-115).** A discharge now records when the encounter ended. Outbound HL7 v2 sent the admission time in PV1-45, the discharge time, so a receiver could take an admission as a finished stay. It is now in PV1-44.

- **Dependency, `rusty_paseto` 0.10.2 (FND-75):** clears RUSTSEC-2026-0714. The server was not exposed: it does not use the parsers the advisory is about.

## 2026-12-21 - Release 0.53.0 (REL-6)

- **Release 0.53.0 (REL-6):** server, domain, and HL7 v2 crates bumped to `0.53.0`; migrations crate bumped to `0.5.0` (front-end requirement updated to match); `spec/openapi.json` and `patient-administration-system-ui-with-svelte/src/lib/server/api-types.ts` regenerated. Includes the POSIX `dash` compatibility fix invoking `ci-local.sh` with `bash` (`.githooks/pre-push`, `scripts/ci-local-test.sh`).
- **Dependencies and licence alignment (DEP-10):** applied Dependabot PRs #49 (CodeQL action 4.39.7, `GHSA-r4rr-x8p7-qv2x`), #50 (`action-gh-release` 3.0.6), #51 (`install-action` 2.91.2), and #56 (8 UI devDependency updates); updated 34 packages in `Cargo.lock` (`global-min-publish-age = "2 days"`); updated `deny.toml`'s reason for `RUSTSEC-2026-0543` (`chrono` now enters solely via `patient-administration-system-frontend` dev-dep `axa-test -> axum-test -> expect-json`); aligned `patient-administration-system-frontend/Cargo.toml` and `LICENSE.md` to the full eight-licence SPDX expression.
- **Schema.org JSON-LD entity and FAQ markup (FR-261, DOC-8):** every SvelteKit HTML response includes a valid `<script type="application/ld+json">` Schema.org `SoftwareApplication` record in `<head>` matching the page locale and all eight SPDX licence URLs; added `scripts/generate-faq-schema.py` and generated `docs/faq/schema.jsonld` (`SoftwareApplication` + `FAQPage`), wired into `just docs-scripts`, `just script-tests`, and `just generate`.
- **Documentation harmonization (DOC-8):** updated stale locale counts (52 web locales, 21 mobile language catalogues), `jiff::Timestamp`, 6-crate workspace layout, folded `tests/main.rs`, `FR-253`/`FR-255` RTT breach rule, `just smoke`/`changed`/`ci`, and `llms.{txt,json}` across `spec/`, `docs/`, `skills/`, `AGENTS.md`, `AGENTS/`, `CLAUDE.md`, `README.md`, and `CONTRIBUTING.md`.

- **Change-aware smoke gates and faster UI unit tests (QUAL-60):** 15 additional pure UI unit tests now run in Vitest's `node` environment (cutting `pnpm run test:coverage` from `3.21s` real / `10.52s` user CPU to `1.44s` real / `5.31s` user CPU at unchanged >= 95% coverage); `scripts/ci-changes.sh` classifies changes across `rust`, `ui`, `swift`, `kotlin`, and `docs`; `scripts/ci-local.sh` gains `--smoke`, `--changed [base]`, `--quick`, `--list`, and `--fail-fast`/`--keep-going` (`just smoke`, `just changed`) while preserving classic worktree+Postgres mode; and `.githooks/pre-push` defaults to `PAS_PRE_PUSH_MODE=smoke` with SHA-256 stamp deduplication across `origin`'s four push mirrors. **Not done / not verified here:** `rust-db`, `fhir-validation`, `deny`, UI build/bundle/audit/Playwright e2e, container builds, and live multi-mirror `git push` runs (hook deduplication was tested with `scripts/ci-local-test.sh` in a throwaway repo).
- **Safety fix, whose message is it (FR-257, WPAS-23, H-23):** an inbound HL7 v2 message, and an A40 merge, found a person by number alone, so two hospitals' patients with the same number could be confused or merged. The issuer and date of birth must now agree; what cannot be told is refused for a person to check. **On upgrade,** records made earlier from messages name no issuer and match only on an equal date of birth.
- **Data-loss fix, updates by message (FR-260, WPAS-28):** an HL7 v2 `A08` replaced the person's whole record with the little a message holds, so a change of address could remove other identifiers, a mobile number or an email address. It now changes only what the message says, and `A31` is accepted too. **If you took A08 messages before this, check records for lost identifiers and contact details.**
- **Fix, numbers marked old (FR-250):** a number that person-service marks `old` under its own field name (`use_type`) was not recognised and could be texted; it is now never used.
- **Fix, printed letters (FR-111, NOT-12):** letters to patients with no postal address could fill the front of the print queue and stop every letter behind them; an export now looks past them. If person-service cannot answer, the export fails instead of counting the patients as having no address.
- **Bookings made by another system (FR-259, WPAS-24):** the other system's own appointment id is now kept, so it can move, change, cancel, delete (`S17`) or mark missed (`S26`) what it booked. Before, the patient could be reminded of an appointment that had moved. Adds a migration.
- **An inbound cancellation is no longer recorded as the patient's (FR-258).**
- **Privacy fix, totals in the anonymous figures (FR-90, SEC-12):** a hidden small group could be worked out from a report's total, or by asking the same question with one split fewer. More cells are now withheld where that was possible, and a total that is itself a small group is withheld (`null` in the API, `–` on the page).
- **Operator pages say when a list stops short (FR-256, TST-11).** The RTT page could show 500 as the number of pathways and "all within threshold" while a breach sat past row 500.
- **The wait target is a setting (FR-255, QUAL-40):** a new referral-to-treatment pathway takes its target from `PAS_RTT_BREACH_WEEKS`, so a country with another target no longer gets 18 weeks from the code. Unset, it is 18 as before.
- **Fuzzing at full speed again (QUAL-51, QUAL-52):** the HL7 v2 codec is a crate of its own, so the weekly fuzz targets build optimised without the server.
- **Privacy fix, who read what over FHIR (FR-196, OFH-2):** reading an encounter, appointment, observation or coverage over FHIR (R5 or R4), or searching for those that changed, left no record of the read. Each now writes one: a read of that patient, or a search with its count. The bulk export already recorded itself.
- **Record holds and disposal decisions (FR-254, OFH-3):** an administrator can hold a patient's records, with a reason, and record a decision to keep or dispose of a class of them. A held patient is never cleared for disposal, and the database refuses to edit a decision (migration 89). Nothing is deleted: there is no disposal job until a records manager confirms the rules.
- **Fix: a patient merge now shows in "what changed since" polls (TSC-6).** Merging two patient records moved their appointments, encounters, referrals, waiting-list entries, pathways and other rows to the surviving record without marking them changed, so a system polling `updated_since` or `_lastUpdated` never saw the move. Each moved row is now marked changed at the time of the merge. The same is true of a merge of two staff records, which moves their appointments, encounters, referrals and schedules.
- **A failed weekly run is no longer silent:** `just scheduled` lists the last scheduled run of each workflow (fuzz, mutation, load, CodeQL) and fails when one failed; the local gate prints it as a warning at the end of every run.
- **NIS2 statement of security measures (EU-5, draft):** `governance/nis2-security-measures.md` takes each measure of NIS2 Article 21(2) and says what the project provides, with evidence, what the deploying organisation must do, and what is missing.
- **FHIR Flag changes (TSC-6):** `GET /fhir/Flag?_lastUpdated=ge…` gives every patient's reasonable adjustments recorded, ended or moved at a merge in a window, oldest change first, a page at a time; each Flag now carries `meta.lastUpdated`. Migration 87 adds `updated_at` to `reasonable_adjustments`, filling existing rows from when they were recorded or ended.
- **A token for one integration (TSC-5):** a service token with `integration=<name>` (`hl7v2`, `fhir-read`, `fhir-bulk`, `reporting`, `changes` or `audit-export`) reaches only that integration's endpoints, so a leaked interface-engine or export token can do nothing else. Tokens without it behave as before. See "Issuing API tokens" in `operations/deployment.md`.
- **RTT pathways that changed (TSC-6):** `GET /api/rtt?updated_since=…` lists the pathways started, paused, resumed, stopped or reinstated in a window, a page at a time, for a system that polls (migration 86 indexes it).
- **Indexes for change polls and the audit export (migration 85):** the "what changed since" lists and the daily audit export read their window from an index instead of the whole table. On a large database the migration takes a moment per table while it builds them.
- **FHIR Encounter changes (TSC-6):** `GET /fhir/Encounter?_lastUpdated=ge…` gives the visits and admissions changed in a window, oldest change first, a page at a time, as the Appointment search already did.
- **Keycloak restore drill (OPS-8):** `scripts/keycloak-restore-drill.sh` restores Keycloak's database from a fresh backup into throwaway containers and proves the backup's administrator can sign in and the realm's users are all there. The backup guide gains the Keycloak backup command and the order for restoring the PAS, Keycloak and the upstream services together.
- **Fix, RTT breaches (FR-253, WPAS-10):** a pathway was shown as breaching only after a whole extra week, so an 18-week pathway at 18 weeks and six days was not flagged. A breach is now any time over the target. A repeated start or resume no longer loses time already waited.
- **Operator pages, breaking for some deployments (DASH-1):** in production the operator pages, which have no sign-in, refuse to start on an address other than loopback unless `PAS_DASHBOARD_BEHIND_SIGN_IN=true` says a sign-in proxy or a private network stands in front.
- **Fix, audit actor:** with a shared API token or no token (trusted-caller mode), changes made through the UI were audited with no actor, and pausing messages from the UI was refused. The person the UI acts for (`X-On-Behalf-Of`) is now recorded when the request names no `X-User-Id`. Per-user token deployments were not affected.
- **A daily copy of the audit log (FR-252, SEC-11):** `GET /api/audit/export` gives a day's audit rows as JSON lines with their SHA-256 on the last line. Keep each day's file in storage the PAS cannot write to; exporting the same day again and comparing the digest shows whether any row was added, changed or removed since.
- **Metrics, breaking:** the background-job metrics (`pas_job_runs_total`, `pas_job_last_success_timestamp_seconds`, `pas_job_failures_in_a_row`) label the job `task`, not `job`. Prometheus sets `job` on every scraped series and renamed the server's to `exported_job`, so the example reminder alert could never fire. Change any dashboard or rule that used `job=` or `exported_job=` for these. The example alert rules now have `promtool` tests, run in CI.
- **Messaging pause in the UI (FR-248):** an administrator can pause and resume every outgoing message to patients from the reminders page, with a reason, and sees who paused them and since when. The 11 new strings are first drafts in every locale but English.
- **Privacy fix, HL7 v2 (FR-250):** the telephone number sent to other systems in PID-13 is no longer the first on the patient's record whatever it is marked: a number marked `old` or out of its period, or an email address, is never sent.
- **Accessibility fix:** Escape now closes the language menu and returns the focus to it. The language and theme menus are tested by keyboard in CI.
- **Accessibility:** every signed-in page is now walked with the Tab key alone in CI (skip link, every control reached, visible focus, no keyboard trap). It found nothing to fix.
- **Messages (FR-251):** the built-in reminder and slot-offer templates are created when the server starts, not when the first one is needed, so their wording can be reviewed and changed before any message goes out. A new installation now lists eight templates instead of none.
- **Docs:** [`docs/tutorials/message-templates.md`](docs/tutorials/message-templates.md), a guide to writing and changing a message to patients: the placeholders, the cost as a text, every language at once, and safe edits.
- **Fix:** `POST /api/letter-templates/check-sms` can cost a body that uses `patient.name.text`, `family` or `given_names`.
- **Privacy fix, who a message goes to (FR-250, SEC-10):** when the address comes from the upstream person record, a phone number or email address marked `old`, or outside its `period`, is no longer used; a mobile is preferred for a text, then the lower `rank`. Before, the first on the list was used whatever it was marked. If your person records carry neither `use` nor `period`, nothing changes.
- **Operations:** `operations/alerts/pas.rules.yml`, an example set of Prometheus alerting rules for the server's metrics, kept to the metrics the server really emits by a test. The thresholds are starting points for a deployment to set.
- **Fix, the name in a message (FR-249):** a reminder, offer or nudge to a person whose record holds a list of given names (the shape the upstream person service sends) read `Hello ["Jane", "Q"],`; a record with a list of names, or a name held only as text, was greeted with no name. Templates now always get `patient.name.given` as one string, with `given_names`, `family` and `text` beside it. **If you wrote your own template** that indexes the list (`patient.name.given[0]`), change it to `patient.name.given`.
- **Incidents, one switch for every outgoing message (FR-248, SEC-9):** `PUT /api/admin/messaging/pause` with a reason stops reminders, the reminder ladder, waiting-list offers and messages sent by hand, on every channel but print, on every server and with no restart; `DELETE` resumes, and reminders that came due go out then. Administrators only, audited, with `pas_messaging_paused` and `pas_messaging_paused_seconds` in the metrics. Migration 84.
- **CSV:** the three copies of the code that writes one CSV cell are one (`domain::csv::field`). The mail house's print file now also defuses a cell that starts with a tab or a carriage return, as the report and analytics files already did. A printed letter for a person whose name is held only as text is no longer addressed to a blank name.
- **Security fix, outbound HL7 v2 (NFR-47, SEC-8):** a name, address, telephone number, reason for an appointment or bed code containing `|`, `^`, `&`, `~`, `\` or a line break was written into ADT and SIU messages unescaped, so it could add a field or a segment to what a downstream system received. Every such value is now escaped. A downstream system that compared raw PID-5 text will see escape sequences where it saw the bare character before.
- **Names (QUAL-40 finding 10):** a person whose name has no family part, or is held only as text, is no longer sent with an empty PID-5 or shown with a blank name.
- **Accessibility:** the 400% zoom (320 pixel) reflow and WCAG 1.4.12 text-spacing checks now run on every signed-in page, not only the pages a patient reaches from a message. They found nothing to fix.
- **Audit, by who (FR-247, SEC-7):** `GET /api/audit/actor?user_id=…` or `?user_ip=…` lists what one account or one address did in a window of up to 31 days. Administrator only; the query is itself audited. Migration 83 adds the indexes.
- **Incident procedure (EU-5, a draft):** `operations/incident-response.md` gives the notification clocks, what the audit and disclosure routes can answer in an incident and their limits, how each secret is rotated, and what the software cannot do.
- **Security, the audit log (NFR-46, SEC-6):** migration 82 makes `audit_log` append-only in the database: an update, a delete or a truncate is refused. It was append-only by custom before. A database owner can still drop the triggers.
- **Dates in the message's language (FR-246, QUAL-40 finding 4):** a reminder or an offer sent from a German, French or Arabic template no longer carries an English date. The PAS's own reply texts are still English and Welsh only.
- **The demos run in CI (DOC-5):** `scripts/demo-test.sh` (`just demos`) runs `demo.sh` and `demo-appointment.sh` against a server it starts, and fails unless a copy of each with a renamed field fails. The demos now stop at an error instead of printing it and carrying on, and `demo-appointment.sh` takes `PRACTITIONER_ID`.
- **European Union:** `governance/european-union.md` is a first, unreviewed map of what a deployer in the Union meets (GDPR, national health law, MDR, the AI Act, NIS2, the European Health Data Space, EN 301 549, eIDAS, the Cyber Resilience Act), what the PAS has for each and what is missing; tasks EU-1 to EU-9 and open question 25. No code changed.
- **Security, where a request came from (NFR-44, SEC-2):** with per-user authentication, the audit log's `user_ip` and `user_agent` for a verified person or carrier are the connection's peer address and the request's own `User-Agent`; an `X-User-Ip` or `X-User-Agent` they send is discarded, where before it was recorded as sent and passed to `person-service` and `worker-service`. A trusted service may still name them for the person it acts for. In every mode an `X-User-Ip` that is not an IP address is left out. **Operators:** audit rows for people who call the API directly now hold an address where they held none (behind a proxy, the proxy's).
- **Security, FHIR links (NFR-45, SEC-2):** a `Host` header that is more than a name or address and a port no longer reaches a FHIR `fullUrl`, a `self` or `next` link, or a bulk export's file address; the link names `localhost`. The server warns at start-up, outside development, when `PAS_FHIR_BASE_URL` or `PAS_FHIR_R5_BASE_URL` is unset: set both.
- **A first appointment to look at:** `patient-administration-system-with-rust/demo-appointment.sh` makes a schedule and a slot, books it for the development patient and, with `KEYCLOAK_URL`, records the identity check, so the portal and the staff calendar have something to show; `demo.sh` and it send the development token when the API requires one. `docs/tutorials/first-appointment.md` walks through it.
- **For newcomers (DOC-4):** architecture decision records under `docs/decisions/`, a longer glossary (`spec/04-glossary.md`), and first tasks in `CONTRIBUTING.md`.

- **Anonymous-figures page (FR-245, SEC-4):** a person with the Keycloak role `aggregates-only` sees only `/inspector`, the suppressed appointment-outcomes and refill-rates figures, and every other page refuses them. The UI's backend tells the API to hold those calls to the same limit (`X-On-Behalf-Of-Role`).

- **Aggregates-only role (FR-244, SEC-3), for application-wide auditing, reporting, regulatory and government compliance, and jurisdictional legal requirements:** a token with `role=aggregates-only` may read only the suppressed analytics feed (`/api/analytics/appointment-outcomes`, `/api/analytics/refill-rates`) and is refused everything else, whatever other attributes it carries.

## Release 0.52.0 (2026-12-10)

Server and domain crates 0.52.0, migrations crate 0.4.0. Tag `v0.52.0`. **Before upgrading:** migrations 77 to 81 run on start-up with `pas-migrate up`; set `PAS_EXPORT_KEY` before using the FHIR bulk export.

- **`ring` is no longer a TLS provider (PQC-6):** `authentication-verifier` 0.10.0 fetches its key set over `rustls` on `aws-lc-rs`, so nothing in the build selects `ring` for TLS. `ring` is still compiled for `rusty_paseto`. `scripts/check-crypto-inventory.py` now allows no crate to select it.
- **FHIR bulk export (FR-243, OEMR-7, OFH-9):** `GET /fhir/$export` queues an export of appointments, encounters, slots and schedules as NDJSON, with polling, cancel and download routes. Files are sealed at rest with AES-256-GCM under `PAS_EXPORT_KEY`, expire after `PAS_EXPORT_HOURS`, and every request, download, cancellation and expiry is logged. Patients are pseudonymised and free text left out (migration 81).
- **Follow-up past its target (FR-242, OEMR-13):** a waiting-list entry past its follow-up target date with nothing booked opens a work item in the booking queue, which closes when the entry is booked, leaves the list or gets a later target (migration 80).
- **Conformance evidence (OEMR-10):** `spec/conformance-evidence.md`, generated from the FHIR validator script, the FHIR sample dump, the HL7 v2 golden tests and the IHE Scheduling test, and checked in CI; `just conformance-release` writes a copy naming the released commit.
- **DTAC self-assessment review date (OEMR-9):** the self-assessment states the version it assessed and a review-by date, and `just docs-scripts` fails once the date has passed or the server's major version has moved on (`scripts/check-dtac-review.py`).
- **Scheduled job status (FR-241, OEMR-5):** each background job's last run, outcome, last success, runs and failures are recorded for every replica to read (migration 79); `GET /api/admin/jobs` shows them to an administrator, and `/api/health` is `degraded` with the job named in `stale_jobs` when a job has not succeeded for twice its interval.
- **Appointments still without an outcome (FR-240, OEMR-4):** an appointment that has ended still booked or arrived opens a `no_outcome` item in the booking work queue, due by the next working day, and closes when the outcome is recorded. Migration 78 widens the work-item kinds and adds an index.
- **Disclosure log (FR-239, OEMR-3):** `GET /api/patients/{id}/disclosures` lists what left the PAS about one person and to whom: outbox events and subscriber deliveries, carrier messages, postal print batches and transport bookings, with no content. Events are recorded as they are sent, so the log starts with this release.
- **Subject access export (FR-238, OEMR-2):** `GET /api/patients/{id}/subject-access` returns every row the PAS holds about one person, one array per table, with the tables not exported and why. Administrator only, audited as an `export` with its counts. Which tables are read is checked against the personal-data inventory, so a new table that names a person fails the build until it is decided.
- **Licence:** `CECILL-B` (CeCILL-B Free Software License Agreement, a permissive licence under French law) joins the choice of licences, in every manifest, both container image labels, `LICENSE.md`, `LICENSES/cecill-b/index.md`, `CITATION.cff` and the READMEs.
- **Security, sign-in guessing (NFR-43, OEMR-1):** the development Keycloak realm now locks an account for a growing, never permanent, wait after five failed passwords or codes; `scripts/check-realm.py` keeps it so. **An existing development Keycloak keeps its old realm** until the realm is re-imported. A production realm must set the same (`governance/mfa-plan.md`).
- **Changed, clinic activity CSV export (FR-109, FR-110):** the CSV adds 11 trailing columns and appends a `total` summary row carrying grand totals, `lead_time_days`, `open_pathway_weeks`, and `breaching_pathways` even when no activity rows match the range; `FR-109` now matches `FR-110` on empty utilization (`null` / empty CSV cell).
- **Fixed (2026-12-07 audit):** confirmed interpreter requests preserve confirmation history on cancellation (migration 77), series and HL7 `SIU^S12` bookings raise interpreter requests cleanly, write-back serializes distinct concurrent replies on the appointment and rejects reused `message_id`s with changed slot/modality/barrier fields, in-flight transport bookings cancel cleanly when an appointment is cancelled mid-call, and the Svelte `/schedule` 4-week view uses civil-date midnight east of UTC+12 and renders the 28-day grid when empty.
- **Dependencies (DEP-7):** `er7` 0.5.1, `tower-http` 0.7 in the front-end, 30 lockfile updates, SvelteKit 3.5.2, Vite 8.4.2, the Lily theme picker 0.6.0.
- **Tests:** the server crate's integration tests are one binary, `tests/main.rs`, with two that need a process of their own kept apart (QUAL-59); the weekly mutation job selects tests with a nextest filter.
- **Tooling:** Rust pinned to 1.100.1 (MSRV 1.98); the FHIR validator runs 10 launches instead of 24 (TST-1); the two browser suites share one UI build and the prebuilt token issuer (TST-2); `pg_restore --exit-on-error` in the restore test; `serde_json` 1.0.157 (RUSTSEC-2026-0649).

## Release 0.51.0 (2026-12-07)

Server and domain crates 0.51.0, migrations crate 0.3.0. Tag `v0.51.0`. **Before upgrading:** set `PAS_TIMEZONE`, and move a PostgreSQL 18 data volume to 19.

- **Fixed, packaging:** the built-in suspected-condition profiles moved into the domain crate (`domain/profiles/`); from outside it, the crate could not be published.
- **Breaking, clinic activity report (FR-110):** with nothing to compute them from, `utilization` and the `mean`, `median`, `p90` and `max` of the statistics are `null` (an empty CSV cell), where they were `0`. A reader that expects a number must allow for that.
- **PostgreSQL 19 replaces 18** in the development stack, the compose files and CI. **An existing 18 data volume will not start under 19**: move it first (`operations/deployment.md`, "Upgrading PostgreSQL").
- **Spec, NFR-40:** organisations, clinicians and patients may be in multiple time zones. Not built (TZ-1).
- **"Now" (NFR-42, TZ-3):** wherever the API, FHIR, CSV or HL7 v2 take an instant, `now` is accepted and saved as the UTC instant of receipt. Not for a session template's time of day.
- **Breaking, time zone (NFR-41, TZ-2): set `PAS_TIMEZONE` before upgrading.** There is no longer a Europe/London default. Unset, time entry is refused (API, HL7 v2 and the web UI), reminders and offers are not sent, and reads that need a clock fail. An unrecognised name is an error.
- **Migration 76, referrals lost by an earlier move (AUD-2a, FR-237):** given back where the move was recorded; what could not be told is recorded for a person to check. Count both after upgrading (`operations/runbook.md`).
- **Fixed, restore drill (AUD-6):** a database with no tables no longer passes the drill by comparing two empty lists.
- **Merged:** GitHub's `main` and the work that existed only in this checkout are one history (REC-1). Where both had fixed the same audit finding, GitHub's fix is the one kept.
- **Changed, UI server log:** an identity-proofing subject is always hidden in a logged route.
- **Changed, HL7 v2 over HTTP (HUB-11, audit PA-16, DEV-4):** each mutating `/api/hl7/v2/` path takes only the MSH-9 type the MLLP routing table sends to it; any other type is answered AR, changes nothing and is not remembered. A sender that posted another type to a path must be corrected.
- **Changed, releases (REL-3, audit PA-08):** a tag publishes images only when `ci-ok` passed for that exact commit (`scripts/release-gate.py`, waiting up to an hour for a running CI) and the SBOMs are built; a dry run is gated the same way and still publishes nothing.

- **Dependencies:** `curve25519-dalek` 5.1.0 (RUSTSEC-2026-0620), `sha2` 0.11.3 and `pin-project-lite` 0.2.19 (both had been yanked).
- **Security policy:** RUSTSEC-2026-0620 is accepted in `deny.toml` for `curve25519-dalek` 4.1.3 only because builds use stable Rust (GATE-1).

- **Fixed, appointments calendar (FR-10):** the month, week and four-week views showed no appointments; only the agenda did.

- **Fixed, staff schedule (FR-10):** the four weeks start at the clinic's midnight, not UTC's, are 28 days on the clinic's calendar, and are shown whole even when empty.

- **Fixed, patient rebooking (FR-62):** times held for another patient, or whose room or clinician is busy elsewhere, are no longer offered.

- **Changed, waiting list (FR-108):** `POST /api/waitlist` with a `referral_id` now refuses a referral that is unknown, another patient's, or already ended or listed, and marks it waitlisted.
- **Fixed, referral booking (FR-106):** a later free slot is no longer missed when the first 25 cannot be taken.

- **Fixed, referral waiting list (FR-108, FR-220):** listing a referral is one transaction, so it can no longer leave a duplicate entry, reopen a closed referral, or leave a suspected cancer waiting at routine priority.

- **Fixed, double-booking (FR-101):** writes arriving together for one patient (slot booking, rebooking, series, HL7 S12 and S13) could each pass the overlap check; they now run one at a time per patient.

- **Fixed, rebooking (FR-20):** a move refused while booking (room busy, slot held for someone else) no longer cancels the original appointment.
- **Fixed, urgent pathways (FR-214):** the hold on a patient's own cancel now follows a moved appointment and covers waiting-list bookings. Appointments moved before this fix are not repaired (AUD-2a).
- **Fixed, pre-admission (FR-200):** cancelling a reserved bed ends that bed's encounter, not the patient's latest, and is refused for another patient.

- **Changed, TLS key exchange (NFR-39):** the server, front-end, migrator and load generator use the `aws-lc-rs` provider, which offers the hybrid `X25519MLKEM768` first; classical peers still connect. This includes connections to PostgreSQL, since `axa` 0.25.0 and `axa-postgres-sqlx` 0.2.2 (the server must set `ssl_groups`). The MLLP listener counts the group each handshake negotiated (`pas_hl7_tls_handshakes_total`). Building now compiles `aws-lc-sys` (a C compiler is needed). New: [cryptography inventory](governance/cryptography-inventory.md), `just crypto`, `scripts/check-pg-tls-groups.sh`.

## Release 0.50.0 (2026-11-24)

Server crate 0.50.0 and the domain crate 0.50.0. Tag `v0.50.0`. **Licence:** `CC-BY-SA-4.0` replaces `CC-BY-NC-SA-4.0` in the choice of licences. 0.49.0 was prepared but never tagged, so this release carries its changes too.

- **Changed, arithmetic and conversions (RCA-ENF-3, RCA-CONV-1 to CONV-4):** `clippy::arithmetic_side_effects` and `clippy::as_conversions` are denied in every crate root. A sum that can overflow is checked (`domain::arith::add`, `checked_sum`) or carries a written proof; a narrowing conversion is `arith::narrow` (an error naming the figure); a rate is `arith::ratio`. Timestamp arithmetic that could panic is `time::plus`/`time::minus` (an error). `time::days` takes an `i32` count and cannot overflow; `time::try_days` is an error for a count that does not fit (it used to give the longest duration). Settings that are set but unusable are now errors, not defaults (`env::int`, `env::float`, `env::flag`).
- **New, mobile apps (MOB-1 to MOB-6):** an iOS app (Swift, SwiftUI) and an Android app (Kotlin, Compose) showing a patient's appointments on demo data, drawn with Lily; ten locales (English, Welsh and six first drafts: `ar`, `de`, `es`, `fr`, `hi`, `zh`), Arabic right to left; accessibility audits in light and dark.
- **Changed, dependencies (AXA-16):** axa 0.23 and axa-test 0.14 (0.22 skipped). The front-end builds its service with `AppRoutes::into_app_with`, so its static files, views and request tracing sit inside axa's middleware in one call, and `db` and `task` commands read their configuration with `Config::for_task_from_lookup`, so a bad CORS origin does not stop an operator running them. `cookie` 0.18.3 (RUSTSEC-2026-0594).
- **Changed, dependencies:** Lily `svelte-headless` 0.13.0 and `svelte-theme-picker` 0.5.0; `er7` 0.3.0; Dependabot's `taiki-e/install-action` and `cargo-deny-action` bumps; the lock files at the newest releases that are a day old or more.
- **New, tooling:** `make test-benchmarks` and `make test-coverage` (`bin/test-benchmarks`, `bin/test-coverage`); `make ci-minimum-supported-rust-version` also checks the pinned toolchain.

- **Fixed, TLS:** with reqwest built as `rustls-no-provider` (so only ring is compiled, not aws-lc-rs), no rustls crypto provider was installed, and building any HTTP client panicked ("No rustls crypto provider is configured"): webhooks, subscriptions, the upstream person and worker clients, the OTLP exporter, the key fetch for user authentication, the front end's API clients and the load generator. Each now installs ring once (`tls::ensure_provider` in the server, `services::ensure_tls_provider` in the front end) before it builds a client, and each `main` does so at start-up.
- **Changed, coverage (QUAL-53):** Rust coverage is measured with cargo-llvm-cov (LLVM source-based coverage; cargo-tarpaulin until 2026-11-29) in one run of the unit and database tests; the CI run page shows line coverage per crate (84.8% in total on the first run).
- **New, benchmarks (PERF-3):** the HL7 hub, the outbox backlog, HL7 de-duplication, the working-day calendar and the work queue are measured; the weekly job writes a table of medians to its run page. The work queue's sync, found slow by them, now writes only what changed (0.8 s to 25 ms at 1,000 open items).
- **New, staff work queue (TSC-1):** one queue of the work the PAS already makes for people (calls, follow-ups, list validation, communication-needs reviews, tolerance alerts), each item with a team, a priority, a due date and an owner, at `/api/work-items` and `/api/work-queues/{queue}/next`; items close when their source closes. The UI has a Work page in the staff navigation, with the signed-in person's reminders (past due, and due by the end of the working day), take, give back and take the next.
- **Fixed, messaging (TSC-2):** a reminder or a reminder-ladder step is checked again just before it goes, so an appointment cancelled or moved after the scan found it is no longer reminded and gets no call task; the ladder logs `skipped_not_booked`.
- **Changed, dependencies (AXA-15):** axa 0.20 and axa-test 0.11, with no code change (Zstd is now opt-in in axa; not used here).
- **Changed, time (JIFF-1):** the server, the domain crate, the front-end and the load generator use jiff in place of chrono and chrono-tz: instants are `jiff::Timestamp`, dates `jiff::civil::Date`, and the database binds and reads them through jiff-sqlx. The OpenAPI document is unchanged. Times written with an explicit `to_rfc3339` now end in `Z` rather than `+00:00`, like every other time the API already sent; the instant is the same. Clinic session templates use the service time zone (`PAS_TIMEZONE`, default Europe/London) instead of a fixed London. chrono remains only inside tera 1.
- **Changed, dependencies (AXA-14):** axa 0.19 and axa-test 0.10, with no code change.
- **Changed, structure (QUAL-52):** a new crate, `patient-administration-system-domain` (`patient-administration-system-with-rust/domain/`), holds the business rules with no web or database: the models and state lists, validation, identifiers, the clock, the settings registry, the suspicion profile, the inbound-reply parser and wording, the SMS length rule, the masking helpers, the no-show model, the tolerance tiers, the triage rules, the referral lifecycle, the standby list, the list-validation decision rules and the suspicion waits. The server re-exports them at their old paths, so no import changed.
- **New, security policy (SEC-1):** `SECURITY.md` is a formal policy: scope, reporting, response targets, severity, coordinated disclosure, good-faith research and supported versions.
- **Changed, database (SQLX-1):** the server, front-end and migrations run on sqlx, and `sea-orm` is gone. Migrations are SQL files, and `pas-migrate up` adopts an existing `seaql_migrations` record once.
- **Breaking (FR-206):** REST errors are RFC 9457 problems. See the server crate's changelog.

## Release 0.49.0 (2026-10-21)

Server crate 0.49.0 and `patient-administration-system-migrations` 0.3.0 (`sea-orm` 2.0). Tag `v0.49.0`.

- **Changed, dependencies (DEP-2):** `loco-rs` 1.2 and `sea-orm` 2.0. `cargo deny` now has one ignore instead of nine. The migrations crate is 0.3.0 for the new requirement.

## Release 0.48.0 (2026-10-21)

Server crate 0.48.0 and `patient-administration-system-migrations` 0.2.0 (migrations 39 and 40: the published 0.1.0 stopped at 38). Tag `v0.48.0`.

- **New, tolerances per service or ward, and alerts:** a tolerance can be set for one service or one ward; a measure that turns red opens one alert (event `ToleranceAlertRaised`) that closes when it recovers, and a named person can acknowledge it (TOL-1; `tasks.md`).

## Release 0.47.0 (2026-10-20)

- **New, tolerances:** how much time, money and resources may vary from target, in red, amber and green, with a staff page `/tolerances` (TOL-1; `tasks.md`).

## Release 0.45.0 (2026-10-20)

Server crate 0.47.0 (0.46.0 was not published; it was folded into 0.47.0 with the `er7` and `fhir` crates and the tolerances, see the crate changelog). Last tag `v0.45.0`. Published to crates.io 2026-10-20: `patient-administration-system-migrations` 0.1.0 (now publishable) and `patient-administration-system` 0.45.0. Counts and requirement numbers are in `spec/14-implementation-status.md` and `spec/06-functional-requirements.md`.

- **New, patients and replies:** reminder ladder with escalation to a person (CAP-13); reply links and offer links with single-use tokens; replies by text, link or voice keypad; "R" replies offer real alternative times (CAP-5); reasons on cancel with fitting help (CAS-2); urgent-pathway cancels held for a person (CAP-7); virtual visits with a phone fallback when video fails (CAP-14); WhatsApp opt-in and approved-template rules (CAP-13).
- **New, flow and waits:** standby offers for released slots (PILOT-8); rebooking options (CAP-5); wait-time and lead-time data and "still needed?" checks (CAP-8); referrals, printing, receipts with back-off, identity proofing, transport requests behind a provider interface.
- **New, measurement:** privacy-safe analytics feed with secondary suppression and a per-caller query budget (CAP-11); refill-rate report (PILOT-10); wording experiments (CAS-7); a postcode-to-deprivation lookup and a job that fills age band and quintile; audit trail and reason codes (CAP-6).
- **New, no-show score (CAP-12, CAS-5), off by default:** transparent weighted sum, gated by named fairness and clinical-safety reviews; age is not an input by default; staff see a band and reasons, not a percentage, until calibrated; the call list is a daily top-N matched to call capacity; every clinic starts in shadow and goes live one at a time, with a built-in before/after evaluation. `governance/noshow-model.md`, `governance/noshow-evaluation.md`.
- **New, UI:** staff views for appointment history and long waits (CAP-6, CAP-8); support flag on the agenda; MFA for staff (DTAC-5); keyboard, reflow and text-spacing checks (DTAC-12); ten locales.
- **New, testing:** chaos tests (hostile input to every route, a failing carrier under the ladder, a booking race, a misbehaving API under the UI), seeded and repeatable (`governance/chaos-testing.md`).
- **Fixed:** a panic on multi-byte text in HL7 batches and dates; the API's error text reaching the browser; pages that fell over on a wrong-shaped answer; three tests that failed only at certain times of day or on certain dates.
- **Changed, dependencies:** `sha2` 0.11 and `hmac` 0.13, `tower-http` 0.7, OpenTelemetry 0.33 stack with `tracing-opentelemetry` 0.34, `reqwest` 0.13 (feature `rustls`), `base64` 0.23, `criterion` 0.8, `tokio` 1.54, `uuid` 1.28, `serial_test` 4, `axum-extra` 0.12; GitHub Actions to current majors; Keycloak 26.8, Redis 8, Debian trixie runtime image. **Held back on purpose:** SeaORM 2 and Loco 1.x (a trial broke 20 tests and cleared no further advisories; DEP-2), Tera 2 (a template-syntax risk for user-written letters), TypeScript 7.
- **Docs:** `AGENTS.md` and `CLAUDE.md` at the root; README rewritten for the current state; `governance/` notes for the data route, evaluation design, differencing, NEPTS criteria and chaos testing.

## 2026-10-18

- **New:** `patient-administration-system-ui-with-svelte` (SvelteKit 3 / Svelte 5; Keycloak sign-in; patient appointments and messages; staff calendar, waitlist kanban, schedule gantt, patient grid; admin reminder-template editor).
- **New:** appointment reminders and patient notifications by postal letter, email, SMS, WhatsApp, Apple Messages and the secure portal. Only log-only senders exist; no carrier is integrated yet (see `tasks.md` NOT-3).
- **New:** `podman/` with PostgreSQL 18 and Keycloak 26; Docker replaced by Podman throughout.
- **Renamed:** `patient-administration-system-rust-crate` to `patient-administration-system-with-rust` (package name unchanged).
- **Changed:** `axum` 0.8, `utoipa` 6, `utoipa-swagger-ui` 10, `tantivy` 0.27, `quick-xml` 0.42 and a full `cargo update`. `cargo audit` still reports 6 transitive vulnerabilities (`tasks.md` DEP-2).
- **Fixed:** appointment-series column never renamed to `worker_id` (new migration); the Loco front-end could not start (config, duplicate `/_health`, missing view engine); Postgres 18 volume mount; container image build; racing webhook tests.
- **Added:** `docs/.../digital-technology-assessment-criteria/2.0/index.md`, an NHS DTAC v2.0 self-assessment. It concludes the product would not pass today. `plan.md` and `tasks.md`.

## 2026-06-01 — Option C delegation: shipped (PAS v0.44.0 + frontend v0.2.0)

The Option C identity delegation work that Phase 0 (below) doc-led
on 2026-05-30 has fully landed across both member crates. Workspace
state at this entry:

| Crate                                       | Version | Tests        | Notes |
| ------------------------------------------- | ------- | ------------ | ----- |
| `patient-administration-system`             | 0.44.0  | 358 lib      | PAS Axum workflow service; identity delegated upstream |
| `patient-administration-system-frontend`    | 0.2.0   | 17 lib       | Loco-rs UI; patient reads via HTTP client against person-service |
| `patient-administration-system-migrations`  | (unbumped) | 0 lib    | sea-orm migration crate; gained `m20260601_000006_delegate_identity` (forward-only destructive) |

What landed since Phase 0:

- **Phase 1 (clients).** `src/upstream/` module with `PersonClient` /
  `WorkerClient` traits, `HttpPersonClient` / `HttpWorkerClient`
  reqwest impls, and `StubPersonClient` / `StubWorkerClient` test
  stubs. `Error::Upstream` variant + 503 mapping.
- **Phase 2 (destructive migration).** Tables `patients`,
  `practitioners`, `practitioner_roles`, `departments` dropped
  CASCADE. 18 `patient_id` columns → `person_id`; 13
  `practitioner_id` family columns → `worker_id`. v0.43 search
  engine (Tantivy patient index) removed.
- **Phase 3a (REST + FHIR proxies).** 16 patient / practitioner
  proxy handlers + 2 HMAC merge webhooks. Transparent
  passthrough to upstream JSON shapes under PAS envelope.
- **Phase 3b1–3b3 (PAS-owned typed handlers).** Every non-identity
  REST surface restored on top of the new schema: ADT, scheduling,
  billing, coverage, consent, encounter, audit, admin, waitlist,
  series, letters, facility/ward/room/bed CRUD.
- **Phase 3c1–3c3 (HL7 v2 inbound).** 18 inbound handlers covering
  ADT^A01/A02/A03/A04/A05/A06/A07/A08/A11/A12/A13/A21/A22/A23/A28/A38/A40
  + DFT^P03 + SIU^S12/S13/S14/S15 + MFN^M02 (staff) +
  MFN^M05 (location) + batch envelope dispatcher. Every inbound PID
  resolves through the upstream's search-then-create dedup pipeline.
- **Phase 3c4 (HL7 v2 outbound).** New `src/streaming/hl7v2_publisher.rs`
  subscribes to the outbox, hydrates Encounter / Appointment / Bed
  locally + Person via `PersonClient`, encodes
  ADT^A01/A02/A03/A04/A05/A06/A07/A11/A12/A13/A38 +
  SIU^S12/S13/S14/S15/S26, MLLP-frames over TCP, parses MSA-1.
  `AA` → success; `AE` / `AR` / timeout → outbox retry. New
  `src/hl7v2/encode.rs` with reusable MSH/EVN/PID/PV1/SCH/AIS/
  AIL/AIP builders. MFN^M05 MAD now resolves rooms by LOC-1.2
  code via `RoomRepository::find_by_code`.
- **Phase 3d (bulk interchange).** `PersonClient` gained
  `bulk_export(format)` + `bulk_import(content_type, body)`. 5 new
  routes: `GET /api/patients/export.{json,xml,tsv,csv}`
  (transparent content-type passthrough) +
  `POST /api/patients/import`.
- **Phase 3e (FHIR writes + Bundle).** Typed FHIR Schedule + Slot
  create/update/delete (accept FHIR `actor[0].reference` /
  `schedule.reference` and PAS-native `owner { kind, id }` /
  `schedule_id`). FHIR Bundle POST enforces Decision #4: any entry
  of `resourceType=Patient` or `Practitioner` rejected per-entry
  with a routing hint to person-service / worker-service. FHIR
  Encounter + Appointment create intentionally not exposed; callers
  use typed REST so state-machine + outbox invariants hold.
- **Frontend v0.2.0 (paired release).** `src/services/person_api.rs`
  new; `src/models/patient.rs` rewritten to delegate to it.
  `patients` sea-orm entity removed.

PAS route count: **115** REST (incl. 16 upstream proxies, 28 HL7 v2
endpoints, 5 bulk interchange) + 19 FHIR R5.

## 2026-05-30 — Option C delegation: Phase 0 (docs lead, no code change)

Doctrine-reversal documentation pass. No member-crate version bumps, no
schema change, no code change. The next several phases (Layer 11A–11G
in PAS Axum `spec.md`) implement what this entry describes.

### What changed in the docs

- **Architectural target moved.** The PAS reverses its v0.43.0 §2.3
  "*PAS does not depend on the MPI*" position and commits to the
  Option C end-state: identity (`Patient`) and workforce
  (`Practitioner`) are HTTP-delegated to `person-service`
  (`:5180`) and `worker-service` (`:5181`). The PAS schema drops
  `patients`, `practitioners`, `practitioner_roles`, `departments` in
  the destructive forward-only migration `m20260601_000006_delegate_identity`.
  `patient_id` columns rename to `person_id`; `practitioner_id`
  renames to `worker_id`. No DB-level FKs across the service boundary.
  Integration is **HTTP-only** — no Cargo dep on the upstream crates.
- **Five decisions encoded as defaults** (override before Layer 11A):
  (1) hard runtime dep on the two upstream services, no local cache;
  (2) forward-only migration, no backfill tool — existing local data
  is lost on the upgrade; (3) `GET /api/patients/{id}/audit` proxies
  upstream + merges PAS-owned audit rows; (4) FHIR `transaction`
  Bundles **reject** Patient/Practitioner entries (clients call the
  upstream services directly); batch Bundles still accept them via
  per-entry proxy; (5) `person-service` + `worker-service`
  are the deferred MPI vision realized — abstract MPI references in
  the docs are rewritten to point at them.
- **PAS Axum `spec.md` rewritten end-to-end** for the v0.44.0 target:
  identity section §4.0 + §4.0.1 (delegated, with the proxy endpoint
  matrix and the inbound webhook contract for merge propagation);
  invariants §5 (two new — runtime dep, cross-service writes are not
  transactional); architecture §6.1–§6.8 (new `upstream` layer,
  ~28 entities down from 32, new `Error::Upstream → 503 +
  UPSTREAM_UNAVAILABLE` variant, operational shape including the
  `/api/health` aggregator); module map §6.6 (new `src/upstream/`
  module, `src/search/` deleted, `src/models/{patient,practitioner,
  identifier}.rs` deleted, `src/validation/identifier.rs` deleted);
  schema §9 (`patients`/`practitioners`/`practitioner_roles`/
  `departments` removed from the table list; `m20260601_000006_delegate_identity`
  migration described); deps §10 (`tantivy` removed; `reqwest`
  promoted to first-class for the two upstream clients); env vars §11
  (six new — `PERSON_SERVICE_URL/TOKEN/WEBHOOK_SECRET`,
  `WORKER_SERVICE_URL/TOKEN/WEBHOOK_SECRET`, plus shared
  `UPSTREAM_TIMEOUT_SECS`); coverage targets §12.1 split into v0.43.0
  shipped + v0.44.0 target (lib drops from 506 to ~350–400; integration
  drops from 62 to ~50); Layer 11A–11G added to §13 with explicit
  destructive-migration callouts; §14 acceptance criteria split into
  shipped + target.
- **PAS Axum AGENTS docs:** version banner notes both shipped (v0.43.0)
  and target (v0.44.0); working rules add the no-Cargo-dep rule and
  the cross-service-non-atomicity rule. `AGENTS/architecture.md` adds
  the upstream layer to the layered-design diagram. `AGENTS/models.md`
  banners the three deleted-in-v0.44.0 sections (`patient.rs`,
  `identifier.rs`, `practitioner.rs`) without removing them — they're
  kept for archaeological reference until Layer 11C. `AGENTS/restful.md`,
  `AGENTS/share/match-search-merge.md`, `AGENTS/share/overview.md`,
  `AGENTS/share/technology.md`, `AGENTS/share/auditability.md`,
  `AGENTS/share/availability.md`, `AGENTS/national-person-identifiers.md`
  all gain v0.44.0 target callouts at the top.
- **Frontend `spec.md` + AGENTS:** the front-end loses its direct
  sea-orm read path to patient + practitioner data in v0.2. The
  v0.2 target adds two new reqwest clients (`services/main_person_api.rs`,
  `services/main_worker_api.rs`) that hit the upstream services
  directly with the user's auth context. CSRF write surface is
  unchanged in shape — writes still go through the PAS Axum API
  which internally re-proxies identity-bearing fields.
- **Test counts unchanged** because no code changed. Shipped gates
  remain: cargo build clean, 506 passing lib tests
  (497 PAS + 9 frontend), clippy clean, fmt clean.

### Open questions still flagged for the user (defaults applied above)

1. Existing prod deployments? — assumed none; if any exist, an
   out-of-band export-to-upstream is the operator's responsibility.
2. Service auth between PAS and upstream — defaulted to bearer token
   via `PERSON_SERVICE_TOKEN` / `WORKER_SERVICE_TOKEN`
   (static), with `X-User-*` audit headers passed through per-request.
3. Bench coverage — no changes; the three Criterion suites do not
   touch identity or workforce shape.

### What did NOT change

- No Rust file modified outside doc paths.
- No version bumps on any crate.
- No new workspace member.
- No new Cargo dep.
- `cargo build --workspace`, `cargo test --workspace --lib`,
  `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo fmt --check --all` all still pass.

## 2026-05-30 — Workspace harmonization + audit pass

Documentation + workspace-structure sweep. No member-crate version bumps.

- **Workspace manifest landed.** Added the root `Cargo.toml` that
  `spec.md`, both crate READMEs, and every `AGENTS.md` already
  referenced. Three members: `patient-administration-system-rust-crate`,
  `patient-administration-system-rust-crate/migrations`,
  `patient-administration-system-frontend`. Hoisted `[profile.release]`
  (LTO + single codegen unit + strip) and `[profile.bench]` (inherits
  release) to the workspace root — both member `Cargo.toml`s had been
  carrying `# hoisted to the workspace root` placeholder comments since
  v0.1. `cargo build --workspace`, `cargo test --workspace --lib`, and
  `cargo clippy --workspace --all-targets -- -D warnings` now actually
  resolve.
- **Front-end spec.md created.** New
  `patient-administration-system-frontend/spec.md` — comprehensive
  spec-driven-development document mirroring the structure of the
  rust-crate spec (identity & purpose, scope, stakeholders, functional
  + non-functional requirements, architecture, API, data model,
  dependency stack, configuration, testing, build sequence, acceptance
  criteria, document map, maintenance).
- **Front-end AGENTS files created.** New
  `patient-administration-system-frontend/AGENTS.md` plus
  `AGENTS/{index,architecture,routes,csrf,testing}.md`.
- **rust-crate AGENTS.md / AGENTS/index.md refreshed** to the v0.43.0
  baseline (was anchored at v0.3.4 / CHANGELOG v0.26.0).
- **rust-crate spec.md drift fixed**: §6.1 workspace baseline
  v0.3.4 → v0.43.0; §12.1 / §12.2 / §14 test counts 479 / 54 / 488
  → 497 / 62 / 506; §13 layer-2 task language updated to call out the
  four follow-on migrations that bring the schema from the original 29
  tables to today's 32; OpenAPI handler count refreshed to 131 across
  19 tags.
- **`src/api/openapi.rs` `version = "0.3.0"` → `"0.43.0"`** so the
  rendered Swagger UI page matches the shipped crate version.
- **AGENTS/share/match-search-merge.md** updated to record that merge
  *application* (tombstone, FHIR `replaced-by` link, search drop, A40
  inbound + outbound) lives in the PAS as of v0.11 — only the
  probabilistic *decisioning* still belongs entirely to the MPI crate.
- **examples/README.md**: `localhost:3000` → `localhost:8080`
  (matches the actual default `SERVER_PORT`); added the v0.6 batch
  envelope sample to the file list and a pointer at the full HL7 v2
  trigger surface for readers expecting more than the four ADT
  starter messages.
- **Workspace README.md**: layout block fleshed out (AGENTS dirs,
  test counts, profile-hoist note); See also block links to both
  per-crate `spec.md` + `AGENTS.md` and to the new workspace
  `Cargo.toml`.
- **No code behavior changes.** Workspace gates still all green:
  cargo build clean, `cargo test --workspace --lib` = 506 passing
  (497 PAS lib + 9 frontend csrf), clippy clean, fmt clean.

## 2026-05-30 — PAS Axum v0.43.0: HL7 v2 ADT^A07 (Change Inpatient to Outpatient)

- **PAS Axum v0.43.0** — symmetric pair to v0.41 A06. Adds
  inbound `ADT^A07` for the demotion path: an existing
  Inpatient encounter is converted to Outpatient with the bed
  released. Common real-world flow: an admitted patient is
  reclassified to observation status without a full discharge.
- `POST /api/hl7/v2/change-to-outpatient` looks up the
  patient's currently-open admission by PID-3.1 MRN, releases
  the bed assignment (bed → Cleaning, same as discharge),
  reclassifies the encounter from Inpatient to Outpatient,
  leaves the encounter status as InProgress (still active —
  just no longer admitted to a bed). The admissions row is
  preserved as historical record.
- `AdtService::change_to_outpatient(admission_id, source,
  ctx)` is the underlying service method.
- Outbox event `EncounterDemotedToOutpatient` tagged
  `source: "hl7v2_a07"`. MLLP routing arm + 1 lib unit test.
  Lib total 496 → **497 passing**; workspace lib
  **506 passing**.
- 1 new DB-bound integration test covering: A01 admit → A07
  demote → assert encounter Outpatient+InProgress + bed
  Cleaning; second A07 → 400 (no remaining open admission);
  wrong message type → 400. Integration: 61 → **62** functions.

## 2026-05-30 — PAS Axum v0.42.0: outbound ADT^A06 + REST change-to-inpatient

- **PAS Axum v0.42.0** — closes the v0.41 inbound A06 loop.
  New REST endpoint `POST /api/admissions/change-to-inpatient`
  invokes `change_to_inpatient` without a source tag,
  emitting `EncounterPromotedToInpatient`; the HL7 v2
  publisher fans that out as `ADT^A06` with PV1-3 carrying
  the allocated bed code (same shape as A01).
- Outbound is source-gated on `hl7v2_a06` — events that
  came in via the v0.41 inbound A06 path are silently
  dropped on the outbound side.
- New `encode_adt_a06` wire-encoder + 1 lib unit test. Lib
  total 495 → **496 passing**; workspace lib **505 passing**.

## 2026-05-30 — PAS Axum v0.41.0: HL7 v2 ADT^A06 (Change Outpatient to Inpatient)

- **PAS Axum v0.41.0** — adds inbound `ADT^A06`, the trigger
  for promoting an existing ambulatory (Outpatient /
  Emergency) encounter to a full inpatient admission with a
  bed. Common real-world flow: an ED patient (registered via
  v0.28 A04) gets admitted to a ward bed.
- `POST /api/hl7/v2/change-to-inpatient` looks up the patient
  by PID-3.1, finds their most-recent active ambulatory
  encounter (Outpatient or Emergency in Arrived or InProgress
  state), allocates the bed from PV1-3.3 (must be Available),
  reclassifies the encounter as Inpatient, advances to
  InProgress if still Arrived, creates `Admission` +
  `BedAssignment`. All in one DB transaction.
- `AdtService::change_to_inpatient(patient_id, bed_id,
  source, ctx)` is the underlying service method, signature
  follows the v0.31+ source-tag pattern.
- New repo helpers:
  `EncounterRepository::set_class` (administrative class
  change — no state-machine constraint),
  `EncounterRepository::find_latest_active_ambulatory_for_patient`.
- Outbox event `EncounterPromotedToInpatient` tagged
  `source: "hl7v2_a06"`. MLLP routing arm + 1 lib unit test.
  Lib total 494 → **495 passing**; workspace lib **504
  passing**.
- 1 new DB-bound integration test covering: register via
  A04 → A06 promotes (encounter Inpatient + InProgress; bed
  Occupied); second A06 → 404 (no more active ambulatory);
  unknown patient → 404; wrong message type → 400.
  Integration: 60 → **61** functions.

## 2026-05-30 — PAS Axum v0.40.0: outbound ADT^A23 + REST delete-patient retrofit

- **PAS Axum v0.40.0** — closes the v0.39 inbound A23 loop and
  brings the existing REST `DELETE /api/patients/{id}` handler
  into line with the same safety + outbox semantics. The
  handler now:
  - rejects with 409 if the patient has any open admission
    (same constraint as the HL7 A23 path);
  - wraps the soft-delete + audit + `PatientDeleted` outbox
    write in a single DB transaction;
  - drops from Tantivy as a post-commit best-effort step.
- The HL7 v2 publisher fans out `PatientDeleted` events as
  `ADT^A23` (PID-only, no PV1). Source-gated on `hl7v2_a23`
  so v0.39 inbound events don't echo back.
- New `encode_adt_a23` wire-encoder + 1 lib unit test. Lib
  total 493 → **494 passing**; workspace lib **503 passing**.

## 2026-05-30 — PAS Axum v0.39.0: HL7 v2 ADT^A23 (Delete a Patient Record)

- **PAS Axum v0.39.0** — adds inbound `ADT^A23` for
  "this patient record was created in error" workflows.
  `POST /api/hl7/v2/delete-patient` looks up the patient by
  PID-3.1 (MRN), refuses (409 + AE) if the patient has any
  open admission, otherwise soft-deletes the patient row
  (`deleted_at` set), drops them from the Tantivy search
  index, and writes a `PatientDeleted` outbox event tagged
  `source: "hl7v2_a23"`.
- The safety check (no-open-admission) is the key
  distinguishing constraint vs the existing REST
  `DELETE /api/patients/{id}` — A23 should never be used
  to delete a real admitted patient, only to undo a record
  that was sent in error.
- MLLP listener routes `ADT^A23` to the same path. 1 new lib
  test for the routing. Lib total 492 → **493 passing**;
  workspace lib **502 passing**. 1 new DB-bound integration
  test covering: register a fresh patient → A23 soft-deletes;
  unknown MRN → 404; admitted patient → 409; wrong message
  type → 400. Integration: 59 → **60** functions.

## 2026-05-30 — PAS Axum v0.38.0: outbound ADT^A11 retrofit + REST cancel-admit

- **PAS Axum v0.38.0** — fixes the long-standing backwards
  source-gating on outbound `ADT^A11` (set in v0.4 before the
  boomerang-protection pattern was established in v0.25). The
  outbound publisher now correctly **suppresses** events that
  came in via the HL7 v2 inbound path (`reason == "hl7v2_a11"`)
  and **emits** events from REST / other sources — same shape
  as A04 / A05 / A12 / A21 / A22 / A38 outbound matchers.
- New REST endpoint `POST /api/admissions/{id}/cancel-admit`
  invokes `cancel_admission` without a `reason` tag; the
  publisher fans that out as `ADT^A11` (PID-only, no PV1) so
  the previously-orphan service method is now reachable from
  the REST surface and round-trips to downstream peers.
- `AdtService::cancel_admission` signature changed from
  `(admission_id, ctx)` to `(admission_id, reason, ctx)` where
  `reason` is `Option<&str>`. The HL7 v2 handler passes
  `Some("hl7v2_a11")`; the new REST handler passes `None`. The
  payload now writes the `reason` field only when present.
- Drive-by integration test housekeeping: A11 / A13 / A01
  tests reference the WardOccupancy field as `occupied`
  (not the imaginary `occupied_beds`); A01 facility / ward /
  room codes now carry a random suffix so the test is
  re-runnable against a stale DB.

## 2026-05-30 — PAS Axum v0.37.0: outbound ADT^A21 + A22 + REST leave endpoints

- **PAS Axum v0.37.0** — closes the v0.36 inbound LOA loop.
  Two new REST endpoints
  (`POST /api/admissions/{id}/leave-start` and `/leave-end`)
  invoke `start_leave` / `end_leave` without a source tag;
  the HL7 v2 publisher fans out the matching outbox events
  as `ADT^A21` / `ADT^A22` (MSH + EVN + PID; no PV1 — same
  shape as A03 discharge, the receiver locates the open
  admission by patient identity).
- Outbound is source-gated on `hl7v2_a21` / `hl7v2_a22` —
  events that came in via the v0.36 inbound paths are
  silently dropped on the outbound side. Same boomerang-
  protection pattern as the rest of the inbound/outbound
  pairs.
- New `encode_adt_a21` + `encode_adt_a22` wire-encoders;
  new private `Hl7v2MllpPublisher::emit_loa` helper that
  resolves admission → encounter → patient. 2 new lib unit
  tests for the encoders. Lib total 490 → **492 passing**;
  workspace lib **501 passing**.

## 2026-05-30 — PAS Axum v0.36.0: HL7 v2 ADT^A21 + A22 (Leave of Absence)

- **PAS Axum v0.36.0** — adds the leave-of-absence round-trip.
  `ADT^A21` (`POST /api/hl7/v2/leave-start`) transitions the
  patient's open encounter `InProgress → OnLeave`; `ADT^A22`
  (`POST /api/hl7/v2/leave-end`) transitions it back
  `OnLeave → InProgress`. The bed remains `Occupied` for the
  duration — the patient is expected back.
- Both transitions go through the regular
  `EncounterStatus::try_transition_to` state machine, so
  invalid moves (a second A21 with the encounter already
  `OnLeave`, etc.) come back as 409 + AE with diagnostic.
- Two new `AdtService` methods (`start_leave`, `end_leave`)
  share a private `transition_loa` helper that handles the
  txn shape + audit + outbox. Outbox events
  `EncounterLeaveStarted` (source `hl7v2_a21`) and
  `EncounterLeaveEnded` (source `hl7v2_a22`).
- 2 new lib unit tests (MLLP routing arms for A21 + A22). Lib
  total 488 → **490 passing**; workspace lib **499 passing**.
  1 new DB-bound integration test covering the full
  admit → A21 → A22 round-trip, second A21 → 409, second A22
  → 409, wrong message type → 400. Integration: 58 → **59**
  functions.

## 2026-05-30 — PAS Axum v0.35.0: outbound ADT^A38 + REST cancel-pre-admit

- **PAS Axum v0.35.0** — closes the v0.34 inbound ADT^A38 loop.
  New REST endpoint `POST /api/admissions/cancel-pre-admit`
  invokes `AdtService::cancel_pre_admit` without a source tag,
  emitting `EncounterPreAdmitCancelled`; the HL7 v2 publisher
  fans that out as `ADT^A38` with PV1-3 carrying the released
  bed code.
- Outbound is source-gated on `hl7v2_a38` — events that came
  in via the v0.34 inbound A38 path are silently dropped on
  the outbound side. Same boomerang-protection pattern as
  v0.25, v0.27, v0.29, v0.31, v0.33.
- New `encode_adt_a38` wire-encoder + 1 lib unit test for the
  encoder → lib total 487 → **488 passing**; workspace lib
  **497 passing**.

## 2026-05-30 — PAS Axum v0.34.0: HL7 v2 ADT^A38 (Cancel Pre-admit)

- **PAS Axum v0.34.0** — closes the pre-admit lifecycle that
  v0.32 / v0.33 opened. `POST /api/hl7/v2/cancel-pre-admit`
  ingests `ADT^A38`: looks up the patient by PID-3.1 (must
  already exist — no dedup-or-create on cancel), the bed by
  PV1-3.3 (must be `Reserved`), finds the patient's most-
  recent Planned inpatient encounter, releases the bed
  (`Reserved → Available`) and cancels the encounter
  (`Planned → Cancelled`). All in one DB transaction.
- `AdtService::cancel_pre_admit(patient_id, bed_id, source,
  ctx)` is the underlying service method, signature mirrors
  `cancel_transfer` / `pre_admit` — `source` is `Option<&str>`.
- New repo helper
  `EncounterRepository::find_latest_planned_inpatient_for_patient`.
- Outbox event `EncounterPreAdmitCancelled` tagged
  `source: "hl7v2_a38"`. MLLP routing arm + 1 new lib unit
  test for the routing. Lib total 486 → **487 passing**;
  workspace lib **496 passing**.
- 1 new DB-bound integration test covering A05 → A38 happy
  path; re-cancel when bed is no longer Reserved → 409;
  unknown patient MRN → 404; wrong message type → 400.
  Integration: 57 → **58** functions.

## 2026-05-30 — PAS Axum v0.33.0: outbound ADT^A05 + REST pre-admit

- **PAS Axum v0.33.0** — closes the v0.32 inbound ADT^A05 loop.
  New REST endpoint `POST /api/admissions/pre-admit` invokes
  `AdtService::pre_admit` without a source tag, emitting
  `EncounterPreAdmitted`; the HL7 v2 publisher fans that out
  as `ADT^A05` with PV1-3 carrying the reserved bed code.
- Outbound is source-gated on `hl7v2_a05` — events that came
  in via the v0.32 inbound A05 path are silently dropped on
  the outbound side. Same boomerang-protection pattern as
  v0.25, v0.27, v0.29, and v0.31.
- `AdtService::pre_admit` signature changed from
  `(patient_id, bed_id, ctx)` to `(patient_id, bed_id, source,
  ctx)` where `source` is `Option<&str>`. The HL7 v2 handler
  passes `Some("hl7v2_a05")`; the new REST handler passes
  `None`. The reason tag is now embedded in the outbox payload
  only when present (was previously hardcoded).
- New `encode_adt_a05` wire-encoder + 1 lib unit test for the
  encoder → lib total 485 → **486 passing**; workspace lib
  **495 passing**.

## 2026-05-30 — PAS Axum v0.32.0: HL7 v2 ADT^A05 (Pre-admit Patient)

- **PAS Axum v0.32.0** — adds inbound `ADT^A05` (pre-admit
  patient) on the same HTTP + MLLP surface as the rest of the
  ADT family. Dedups (or creates) the patient from `PID`,
  looks up the destination bed by `PV1-3.3`, locks it (must be
  `Available`), flips it to `Reserved` via the regular state-
  machine transition, and opens an inpatient `Encounter` in
  `Planned` status — all in one DB transaction. No `Admission`
  row or `BedAssignment` is created — the patient hasn't
  physically arrived yet.
- `POST /api/hl7/v2/pre-admit` is the HTTP entry-point; MLLP
  listener routes `ADT^A05` to the same path.
- Each successful A05 writes an `audit_log` row
  (`action = "pre_admit"`) plus an `EncounterPreAdmitted`
  outbox event tagged `source: "hl7v2_a05"`.
- 1 new lib test (MLLP routing arm) + 1 new DB-bound
  integration test covering the happy path + 409 on already-
  reserved bed + 404 on unknown bed + 400 on wrong message
  type. Lib total 484 → **485 passing**; workspace lib
  **494 passing**. Integration: 56 → **57** functions.

## 2026-05-30 — PAS Axum v0.31.0: outbound ADT^A12 + REST cancel-transfer

- **PAS Axum v0.31.0** — closes the v0.30 inbound ADT^A12 loop.
  New REST endpoint `POST /api/admissions/{id}/cancel-transfer`
  invokes `AdtService::cancel_transfer` without a source tag,
  emitting `EncounterTransferCancelled`; the HL7 v2 publisher
  fans that out as `ADT^A12` with PV1-3 carrying the origin bed
  code (PL.3 sub-component) so the receiver knows where to put
  the patient back.
- Outbound is source-gated on `hl7v2_a12` — events that came
  in via the v0.30 inbound A12 path are silently dropped on
  the outbound side. Same boomerang-protection pattern as
  v0.25, v0.27, and v0.29.
- `AdtService::cancel_transfer` signature changed from
  `(admission_id, ctx)` to `(admission_id, source, ctx)` where
  `source` is `Option<&str>`. The HL7 v2 handler passes
  `Some("hl7v2_a12")`; the new REST handler passes `None`.
  The reason tag is now embedded in the outbox payload only
  when present (was previously hardcoded).
- New `encode_adt_a12` wire-encoder + 1 lib unit test for the
  encoder + the existing v0.30 routing test → lib total
  483 → **484 passing**; workspace lib **493 passing**.

## 2026-05-29 — PAS Axum v0.30.0: HL7 v2 ADT^A12 (Cancel Transfer)

- **PAS Axum v0.30.0** — completes the A11/A12/A13 cancel trio.
  `POST /api/hl7/v2/cancel-transfer` reverses the most-recent
  bed transfer for the patient identified by PID-3.1 (MRN):
  releases the destination bed assignment, restores the patient
  to the origin bed, flips destination → `Cleaning` and origin
  → `Occupied`, deletes the cancelled `transfers` row, writes
  the matching audit + outbox events. All in one DB transaction.
- `AdtService::cancel_transfer(admission_id, ctx)` is the
  underlying service method, mirroring the shape of
  `cancel_admission` (A11) and `cancel_discharge` (A13).
- Two new repo helpers in `AdmissionRepository`:
  `find_latest_transfer_for_admission` and `delete_transfer`.
  The `transfers` table is treated as operational (same as
  `discharges`) — cancelled rows are physically removed.
- Origin-bed must be `Available` or `Cleaning` (anything else
  → 409 + AE) — same safety constraint as A13.
- Outbox event `EncounterTransferCancelled` with
  `reason: "hl7v2_a12"`. MLLP routing arm + 1 new lib unit
  test for the routing. Lib total 482 → **483 passing**;
  workspace lib **492 passing**.
- 1 new DB-bound integration test covering the round-trip
  (admit → transfer → cancel-transfer; re-cancel → 404; wrong
  message type → 400). Integration: 55 → **56** functions.

## 2026-05-29 — PAS Axum v0.29.0: outbound ADT^A04 + encounter outbox

- **PAS Axum v0.29.0** — closes the v0.28 inbound A04 loop.
  REST-driven encounter creation for **Outpatient** or
  **Emergency** classes now fires an `EncounterRegistered`
  outbox event; the HL7 v2 publisher fans those out as
  `ADT^A04` with PV1-2 matching the class (`O` / `E`).
  Inpatient encounters continue to use the v0.4 admit flow
  and its `EncounterAdmitted → ADT^A01` mapping.
- Outbound is source-gated on `hl7v2_a04` — events that came
  in via the v0.28 inbound A04 path are silently dropped on
  the outbound side. Same boomerang-protection pattern as
  v0.25 (MFN^M02) and v0.27 (MFN^M05).
- `create_encounter` REST handler now wraps the insert in a
  transaction with audit + outbox writes (it was previously
  audit-only with the audit row written non-transactionally
  after the insert).
- New `encode_adt_a04` wire-encoder helper; 2 new lib unit
  tests cover the encoder. Lib total 480 → **482 passing**;
  workspace lib total **491 passing**.

## 2026-05-29 — PAS Axum v0.28.0: HL7 v2 ADT^A04 (Register Outpatient)

- **PAS Axum v0.28.0** — adds inbound `ADT^A04` (Register
  Outpatient / Emergency) on the same HTTP + MLLP surface as the
  rest of the ADT family. Dedups (or creates) the patient from
  `PID`, then opens an `Encounter` in `Arrived` status with
  `class` derived from `PV1-2` (`E` → `Emergency`, anything else
  → `Outpatient`). No bed allocation — A04 is the orthogonal
  ambulatory complement to A01's bed-allocating admit path.
- `POST /api/hl7/v2/register` is the HTTP entry-point; MLLP
  listener routes `ADT^A04` to the same path.
- Each successful A04 writes an `audit_log` row
  (`action = "register_via_hl7v2_a04"`) plus an
  `EncounterRegistered` outbox event tagged
  `source: "hl7v2_a04"`. Multiple visits with the same MRN dedup
  the patient row but always create a fresh encounter.
- 1 new lib test (MLLP routing arm) + 1 new DB-bound integration
  test covering outpatient + emergency class derivation, repeat
  visit dedup, missing PV1 → 400, wrong message type → 400. Lib
  total 479 → 480.

## 2026-05-29 — PAS Axum v0.27.0: outbound MFN^M05 + bed audit/outbox

- **PAS Axum v0.27.0** — closes the v0.26 inbound MFN^M05 loop.
  PAS-side bed roster changes (REST `create_bed`, new `update_bed`,
  status flips to `OutOfService`) now fire `BedCreated` /
  `BedUpdated` / `BedRetired` outbox events, and the HL7 v2
  publisher fans those out as `MFN^M05` MAD / MUP / MDL.
- Outbound is source-gated on `hl7v2_mfn_m05` — events that came
  in via the v0.26 inbound MFN path are silently dropped on the
  outbound side, same boomerang-protection pattern as v0.25.
- LOC-1.1 = the bed's parent-room code, LOC-1.3 = bed code,
  LOC-2 = bed display name — the same shape the v0.26 inbound
  parser expects, so the contract round-trips.
- REST `create_bed` now wraps its insert in a transaction that
  writes an `audit_log` `create` row plus a `BedCreated` outbox
  event. New `PUT /api/beds/{id}` (`update_bed`) handler at the
  REST surface mirrors v0.25's `update_practitioner` — selective
  field update of `room_id` / `name` / `code` with the same
  audit + outbox semantics. `set_bed_status` additionally emits
  `BedRetired` when the new status is `OutOfService` (alongside
  the pre-existing `BedStatusChanged`).
- No new lib tests, no new integration tests — the v0.26 inbound
  test already exercises the source-gating contract through the
  `source: "hl7v2_mfn_m05"` tag, same pattern as v0.25. Lib total
  remains **488 passing**.

## 2026-05-28 — PAS Axum v0.26.0: MFN^M05 (Master File — Patient Location)

- **PAS Axum v0.26.0** — bed roster sync release. `POST /api/hl7/v2/
  mfn-location` ingests MFN^M05 messages where each MFE+LOC pair
  drives a bed `MAD` / `MUP` / `MDL`. LOC-1 is `PL`-typed —
  LOC-1.1 = parent room code, LOC-1.3 = bed code; LOC-2 = name.
- `MAD` resolves the parent room by code and inserts; `MUP` does
  a full-replace via the new `BedRepository::update`; `MDL` flips
  the bed to `OutOfService` via the existing `set_status_unchecked`
  (operator-authorised bypass, same pattern as v0.4 ADT^A13).
- Atomic per message — same contract as v0.20 multi-FT1 DFT and
  v0.24 multi-MFE MFN^M02.
- New outbox event types `BedCreated`, `BedUpdated`, `BedRetired`,
  all tagged `source: "hl7v2_mfn_m05"`.
- 8 new lib unit tests + 1 new DB-bound integration test. Lib
  total: 471 → 479. Workspace lib: **488 passing**.

## 2026-05-28 — PAS Axum v0.25.0: outbound MFN^M02 + practitioner audit/outbox

- **PAS Axum v0.25.0** — closes the v0.24 inbound MFN^M02 loop.
  PAS-side practitioner roster changes (REST + FHIR POST / PUT /
  DELETE) now fire `PractitionerCreated` / `PractitionerUpdated`
  / `PractitionerDeactivated` outbox events, and the HL7 v2
  publisher fans those out as `MFN^M02` MAD / MUP / MDL.
- Outbound is source-gated on `hl7v2_mfn_m02` (events that came
  in via the v0.24 inbound MFN path are silently dropped on the
  outbound side — no boomerang).
- The outbound MFE-4 / STF-1 primary key reuses the EMR's staff
  id when the row carries an `urn:hl7v2:staff:id` identifier;
  otherwise the PAS UUID is used.
- REST `create_practitioner` / `update_practitioner` /
  `delete_practitioner` now also write **audit_log** entries
  (action = `create` / `update` / `deactivate`). They previously
  bypassed the audit trail entirely — fixed as part of this loop
  closure.
- No new lib tests in this release; the v0.24 inbound MFN
  integration test already exercises both directions of the
  contract through the `source: "hl7v2_mfn_m02"` tag. Workspace
  lib unchanged at **480 passing**.

## 2026-05-28 — PAS Axum v0.24.0: HL7 v2 MFN^M02 (Master File — Staff)

- **PAS Axum v0.24.0** — provider-directory sync release. `POST
  /api/hl7/v2/mfn-staff` ingests MFN^M02 messages with one or
  more MFE+STF pairs. Each pair maps to:
  - `MAD` → create a new practitioner.
  - `MUP` → replace name/gender/birth-date/active on an existing
    practitioner identified by the EMR's staff id.
  - `MDL` → soft-delete via `active = false` (practitioner rows
    are referenced by encounter / appointment / schedule and
    hard delete would orphan them).
- All items in one message are applied in a single DB transaction
  (atomic per message — same contract as v0.20's multi-FT1 DFT).
- New `PractitionerRepository` (additive — the existing inline
  ActiveModel REST handlers are unchanged) with a `find_by_
  identifier_value` mirror of the patient-side query.
- New outbox events: `PractitionerCreated`, `PractitionerUpdated`,
  `PractitionerDeactivated`, all tagged `source: "hl7v2_mfn_m02"`.
- 9 new lib unit tests + 1 new DB-bound integration test. Lib
  total: 460 → 471. Workspace lib: **480 passing**. Integration:
  52 → 53.

## 2026-05-28 — PAS Axum v0.23.0: FHIR Bundle entries for Practitioner / Schedule / Slot

- **PAS Axum v0.23.0** — Bundle-write extension. `POST /fhir`
  Bundle entries now accept `Practitioner`, `Schedule`, and
  `Slot` resources in addition to the existing Patient /
  Encounter / Appointment / Coverage types.
- A single transaction Bundle can now provision a new
  practitioner, their schedule, and slots in one atomic write —
  useful for new-clinic onboarding.
- Transaction semantics unchanged: any failing entry rolls the
  whole bundle back, with the `OperationOutcome` diagnostic
  naming the offending entry index.
- 1 new DB-bound integration test exercises the chained
  Practitioner → Schedule → Slot creation path and the atomicity
  guarantee. Workspace lib unchanged at **469 passing**.
  Integration: 51 → 52.

## 2026-05-27 — PAS Axum v0.22.0: HL7 v2 PID-29/30 + outbound test fix

- **PAS Axum v0.22.0** — wire + cleanup release. Two related
  touches to the HL7 v2 path.
- **Fixes** the pre-existing `tests/hl7v2_outbound_test.rs`
  regression: `CreateFacilityRequest.address` and
  `CreateWardRequest.capacity` are now both optional (the
  request bodies the tests had been sending haven't carried
  those fields), and the test's `"gender": "Female"` /
  `"Other"` cases were corrected to lowercase (matching the
  serde rename). Both outbound publisher tests now pass.
- **Adds** PID-29 (Patient Death Date and Time) and PID-30
  (Patient Death Indicator) round-trip to the PID encoder +
  decoder. `patient_from_pid` reads both; when PID-30 is absent
  but PID-29 is set, deceased is inferred. `pid_from_patient`
  emits PID-29 + PID-30 for deceased patients and stays compact
  (14 fields, no change to the existing wire shape) for living
  patients.
- 6 new lib unit tests on the PID round-trip. Lib total:
  454 → 460. Workspace lib: **469 passing**.

## 2026-05-26 — PAS Axum v0.21.0: FHIR Practitioner/Schedule/Slot write

- **PAS Axum v0.21.0** — FHIR-write release. `Practitioner`,
  `Schedule`, and `Slot` were read-only at `GET /fhir/<Type>/{id}`;
  v0.21 adds the matching `POST` / `PUT` / `DELETE` so FHIR
  clients can fully manage those resources without dropping to the
  `/api/*` REST surface.
- `DELETE /fhir/Practitioner/{id}` flips `active = false` (soft-
  delete via the FHIR `active` flag — practitioner rows are
  referenced by encounter / appointment / schedule and a hard
  delete would orphan those join paths).
- `DELETE /fhir/Schedule/{id}` and `DELETE /fhir/Slot/{id}` are
  hard deletes (invariant §5.3 restricts soft-delete to patients
  / encounters / appointments).
- New repo methods: `ScheduleRepository::{update, delete}` and
  `SlotRepository::{update, delete}`.
- **Fixed**: `PUT /fhir/Patient/{id}` no longer rejects a non-UUID
  client-supplied body id. Per FHIR semantics the URL id is
  canonical; v0.21 strips `body.id` before parsing on all four
  PUT paths (Patient, Practitioner, Schedule, Slot). Unblocks the
  pre-existing `tests/fhir_write_test.rs::fhir_patient_crud` test.
- 2 new DB-bound integration tests (Practitioner CRUD + chained
  Schedule + Slot CRUD). Workspace lib unchanged at **463 passing**.
  Integration: 49 → 51.

## 2026-05-26 — PAS Axum v0.20.0: multi-FT1 DFT^P03 (atomic batch billing)

- **PAS Axum v0.20.0** — billing-interop release. A single
  `POST /api/hl7/v2/dft` message can now carry many FT1 segments;
  PAS posts all charges in one DB transaction. If any FT1 fails
  parsing or the transaction fails, nothing lands — partial
  visits never half-bill.
- All FT1 in one message must share the same FT1-11.2 currency.
  Mixed currencies → 400 + AE (avoids ambiguous account-split
  semantics).
- MSA-3 diag stays `charge=<uuid> account=<uuid>` for single-FT1
  (backwards-compatible with v0.19 senders), switches to
  `charges_posted=<N> account=<uuid>` for multi-FT1.
- Per-FT1 error messages now name the 1-based segment index
  (`FT1[2]-11.1 ...`) so senders with one bad row in a long batch
  can locate it without trial and error.
- 2 new lib unit tests + 1 new DB-bound integration test (with an
  explicit atomicity assertion — a bad second FT1 must not leave
  the first one persisted). Lib total: 452 → 454. Workspace lib:
  **463 passing**. Integration: 48 → 49.

## 2026-05-26 — PAS Axum v0.19.0: HL7 v2 DFT^P03 + billing schema fix

- **PAS Axum v0.19.0** — billing-interop release. New `POST /api/hl7/
  v2/dft` ingests `DFT^P03` (post detail financial transaction)
  charges. The handler parses PID + FT1, dedup-or-creates the
  patient, auto-creates an open billing account in the FT1-11.2
  currency when none exists, and posts the charge with audit + outbox.
  AA's MSA-3 reports the assigned `charge=<uuid> account=<uuid>`.
- Outbound: `ChargePosted → DFT^P03` with source-gate on
  `hl7v2_p03`. New `BillingRepository::find_charge_by_id` +
  `find_account_by_id` enable the publisher to resolve
  `charge → account → patient`.
- Only `FT1-6 = CG` (charge) is accepted; `PY` (payment) and `AJ`
  (adjustment) AE-ACK as unsupported.
- **Schema fix**: `charges.amount_value`, `payments.amount_value`,
  and `invoices.total_value` columns are now `text` (matching the
  SeaORM entities). The previous `decimal(20,4)` declaration
  silently failed at runtime for every write because Postgres
  rejects `text → numeric` implicit conversion. No data migration
  is needed — the bug prevented any rows from being written.
- 11 new lib unit tests + 1 new DB-bound integration test. Lib
  total: 441 → 452. Workspace lib: **461 passing**. Integration:
  47 → 48. The pre-existing `tests/billing_flow_test.rs` now
  passes too.

## 2026-05-26 — PAS Axum v0.18.0: HL7 v2 ADT^A40 (merge patient)

- **PAS Axum v0.18.0** — identity-interop release. New ADT^A40 (merge
  patient — patient ID) surface on both sides of the HL7 v2 wire.
- Inbound: `POST /api/hl7/v2/merge` parses PID (survivor) and MRG-1.1
  (source MRN), looks up the source by MRN, and applies the same
  merge logic as `POST /api/patients/{id}/merge-into/{target_id}`
  (set `replaced_by`, audit, outbox, drop from Tantivy). MLLP
  listener auto-routes `ADT^A40` to it.
- Outbound: `PatientMerged → ADT^A40`. Skips relaying when payload
  `source == "hl7v2_a40"` so we don't echo a merge back to the EMR
  that just sent it. REST-driven merges (no source tag) relay
  normally.
- Bootstrap-friendly: an unknown survivor PID gets created on the
  fly (dedup-on-MRN like A01/A28); the source MRN must already
  exist in PAS.
- 6 new lib unit tests + 1 new DB-bound integration test. Lib
  total: 435 → 441. Workspace lib: **450 passing**. Integration:
  46 → 47.

## 2026-05-25 — PAS Axum v0.17.0: SIU lifecycle completion (S13 + S14)

- **PAS Axum v0.17.0** — closes the v0.16 SIU loop with inbound +
  outbound SIU^S13 (reschedule) and SIU^S14 (modify). PAS now speaks
  the full book → reschedule → modify → cancel lifecycle on both
  sides of the HL7 v2 wire.
- Inbound: `POST /api/hl7/v2/schedule-reschedule` and `POST /api/hl7/
  v2/schedule-modify`. MLLP listener auto-routes `SIU^S13` and
  `SIU^S14`. Reschedule runs an **overlap-excluding** check so a
  row's own time window doesn't flag itself. Modify rewrites only
  `Appointment.reason`; time changes go through S13.
- Outbound: `AppointmentRescheduled → SIU^S13`, `AppointmentModified
  → SIU^S14`. Both source-gated on `hl7v2_s13` / `hl7v2_s14`.
- New helper `AppointmentRepository::find_overlapping_for_patient_
  excluding(_, _, _, _, exclude_id)` so reschedule overlap checks can
  ignore the row being rescheduled.
- 9 new lib unit tests + 1 new DB-bound integration test. Lib
  total: 426 → 435. Workspace lib: **444 passing**. Integration:
  45 → 46.

## 2026-05-25 — PAS Axum v0.16.0: HL7 v2 SIU scheduling messages

- **PAS Axum v0.16.0** — scheduling-interop release. Completes the HL7
  v2 lifecycle alongside the existing ADT coverage: inbound + outbound
  SIU^S12 (notification of new appointment) and SIU^S15 (notification
  of cancellation).
- Inbound: `POST /api/hl7/v2/schedule-book` and `POST /api/hl7/v2/
  schedule-cancel`. The MLLP listener auto-routes `SIU^S12` and
  `SIU^S15` payloads to the new handlers; unknown SIU triggers
  (S13/S14/S17/S26) fall through to `/patient` and AE-ACK as
  unsupported.
- Outbound: `Hl7v2MllpPublisher` learns `AppointmentBooked → SIU^S12`
  and `AppointmentCancelled → SIU^S15`. Skips relaying when the
  outbox payload carries `source: "hl7v2_s12"` / `"hl7v2_s15"` —
  boomerang protection so SIU we just received from one EMR isn't
  echoed back as if PAS originated it.
- SCH-2 (filler appointment id) carries the PAS appointment UUID end-
  to-end. The AA ACK for S12 reports the assigned filler id in MSA-3
  so the sender can record it for subsequent S15.
- 15 new lib unit tests + 1 new DB-bound integration test. Lib
  total: 411 → 426. Workspace lib: **435 passing**. Integration:
  44 → 45.

## 2026-05-25 — PAS Axum v0.15.0: Multinational national-identifier coverage

- **PAS Axum v0.15.0** — identity-interop release. The `Identifier`
  model carries typed factories and per-country format validators for
  the five national healthcare-identifier schemes the workspace cares
  about: United Kingdom NHS Number (existing, now formally validated),
  France Numéro d'Identification au Répertoire (NIR / INSEE), España
  Tarjeta Sanitaria Individual (TSI / SNS CIP), Ireland Individual
  Health Identifier (IHI), and Northern Ireland Health & Care Number
  (HCN). Variants serialize UPPERCASE so existing FHIR / bulk / REST
  payloads using `"NHS"` keep working byte-for-byte.
- New `IdentifierType` variants: `NIR`, `TSI`, `IHI`, `HCN`. New typed
  factories: `Identifier::nir`, `::tsi`, `::ihi`, `::hcn`. New
  system-URI constants alongside the existing `NHS_SYSTEM_URI` /
  `SSN_SYSTEM_URI`.
- New format validators in `src/validation/`: `validate_nhs_number`
  (Mod 11), `validate_nir` (Mod 97 with Corsica `2A`/`2B` substitution),
  `validate_tsi` (alphanumeric envelope), `validate_ihi` (7 digits),
  `validate_hcn` (10 digits), plus the dispatch helper
  `validate_identifier(&Identifier)`.
- `validate_patient` now calls the dispatch helper for every entry in
  `Patient.identifiers`, so invalid national-identifier values surface
  through the existing `Error::Validation` → REST `400 VALIDATION` /
  FHIR `OperationOutcome { invalid }` mapping.
- 30 new lib unit tests (6 in `identifier.rs`, 24 in `validation/`).
  Lib total: 381 → 411. Workspace lib: **420 passing**. Integration
  count unchanged at 44; no new tables, no new migrations, no new env
  vars.

## 2026-05-25 — PAS Axum v0.14.0: Outbox webhook publisher

- **PAS Axum v0.14.0** — interop release. New
  `WebhookEventPublisher` POSTs each outbox `DomainEvent` as JSON to
  a configured URL. New `CompositePublisher` fans out to many
  subscribers so the existing HL7 v2 MLLP peer and a webhook
  receiver can both be active at the same time.
- Webhook wire format: `Content-Type: application/json` body that
  serialises the full `DomainEvent` (`id`, `event_type`, `payload`,
  `at`). Always sends `X-PAS-Event-Id` + `X-PAS-Event-Type` headers.
  When `PAS_WEBHOOK_SECRET` is set, also sends
  `X-PAS-Signature: sha256=<hex>` — HMAC-SHA256 over the raw body.
- Failure semantics align with the HL7 v2 publisher: 2xx ⇒
  published, anything else ⇒ outbox row stays pending and the
  dispatcher retries it. After `PAS_OUTBOX_MAX_RETRIES`, the row
  moves to `outbox_dead_letters` like every other publish failure.
- New env vars: `PAS_WEBHOOK_URL`, `PAS_WEBHOOK_SECRET`,
  `PAS_WEBHOOK_TIMEOUT_SECS` (default 10).
- New direct deps: `reqwest = "0.12"`, `sha2 = "0.10"`, `hmac =
  "0.12"` — all already in the transitive dep tree, zero compile
  cost.
- 12 new lib unit tests (8 webhook + 3 composite + 1 config) +
  2 new DB-free integration tests. Lib total: 369 → 381. Workspace
  lib: **390 passing**. Integration: 42 → 44 (`tests/webhook_test.rs`
  is new and DB-free).

## 2026-05-25 — PAS Axum v0.13.0: FHIR Coverage Bundle write

- **PAS Axum v0.13.0** — interop release. `POST /fhir` Bundle entries
  (both `type: batch` and `type: transaction`) now accept the FHIR R5
  `Coverage` resource, completing the read/write surface introduced in
  v0.10. Coverage rows arrive on the same `CoverageRepository::create`
  path as `POST /api/coverages` — same audit trail, same outbox
  events are produced downstream.
- New `FhirCoverage::into_domain()` parses the wire shape back to the
  domain model. Required fields: `beneficiary` (Patient ref),
  `subscriberId` (policy number), `payor[0].display`, `period.start`.
  Optional: `subscriber`, `type.text`, `relationship.text`,
  `period.end`, `payor[0].identifier.value`.
- Status accepts both FHIR kebab-case (`entered-in-error`) and the
  domain snake_case form. Unknown statuses / unknown `type.text`
  values are rejected with a 400.
- Transaction semantics unchanged: any failing Coverage entry rolls
  the entire bundle back; nothing is left half-written.
- 4 new lib unit tests + 2 new integration tests (DB-bound, gated on
  `DATABASE_URL` like every other DB test). Lib total: 365 → 369.
  Workspace lib: **378 passing**. Integration: 40 → 42 (`fhir_bundle_
  test.rs` grew).

## 2026-05-25 — PAS Axum v0.12.0: per-IP rate-limit middleware

- **PAS Axum v0.12.0** — operational hygiene release. New tower
  middleware caps incoming HTTP request rate per peer IP using a
  hand-rolled token-bucket (no new dep). Slotted outside bearer auth
  so brute-force token guessing is throttled, inside trace so 429s
  still get logged. `/api/health` is exempt.
- New env vars `PAS_RATE_LIMIT_RPM` (default 600 = 10 req/sec) and
  `PAS_RATE_LIMIT_BURST` (default 60). Set RPM to `0` to disable.
- On cap: 429 + `Retry-After` header + standard `ApiResponse` envelope
  with `error.code = "RATE_LIMITED"`.
- `axum::serve` now uses `into_make_service_with_connect_info`
  so peer IP is available to the middleware.
- 8 new lib unit tests + 2 new integration tests (both DB-free —
  they exercise the middleware directly). Lib total: 357 → 365.
  Workspace totals: 365 PAS lib + 9 patient-administration-system-frontend csrf = **374 passing**.
  Integration: 38 → 40.
- See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#0120--2026-05-25).

## 2026-05-25 — PAS Axum v0.11.0: Patient merge / replaced_by tombstone

- **PAS Axum v0.11.0** — closes the long-standing handoff with the
  sister MPI crate. New `Patient.replaced_by: Option<Uuid>` column +
  partial index. `POST /api/patients/{id}/merge-into/{target_id}`
  atomically flips the source to a tombstone (sets `replaced_by`,
  `active = false`), drops it from Tantivy search, writes audit +
  outbox. `GET /api/patients/{id}/replaces` lists the inverse direction
  for a survivor. FHIR `Patient.link[type=replaced-by]` is emitted on
  tombstones so downstream FHIR clients can chase the survivor without
  an extra round-trip.
- New migration `m20260528_000005_patient_replaced_by`.
- New outbox event `PatientMerged { source_id, target_id }`.
- 1 new lib unit test + 1 new integration test. Lib total: 356 → 357.
  Workspace totals: 357 PAS lib + 9 patient-administration-system-frontend csrf = **366 passing**.
  Integration: 37 → 38. OpenAPI: 103 → 105 handlers.
- See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#0110--2026-05-25).

## 2026-05-25 — PAS Axum v0.10.0: Coverage (insurance) FHIR resource

- **PAS Axum v0.10.0** — the Coverage release. New `Coverage` aggregate
  records insurance / self-pay / other payer info per patient with
  optional linkage to a billing `Account`. FHIR R5 `Coverage` read
  surface (`GET /fhir/Coverage/{id}`) lets downstream payer
  integrations consume PAS data through the standard interop path.
- New migration `m20260527_000004_coverage` adds the `coverages` table
  (32 tables total). Partial unique index prevents active-row dupes;
  partial index on `account_id` keeps the linkage lookup lean.
- Six new REST endpoints + one FHIR R5 read endpoint. Coverage rows
  are never hard-deleted — DELETE flips status to `Cancelled`.
- New outbox events `CoverageCreated` / `CoverageUpdated` /
  `CoverageCancelled`.
- 9 new lib unit tests + 1 new integration test. Lib total: 347 → 356.
  Workspace totals: 356 PAS lib + 9 patient-administration-system-frontend csrf = **365 passing**.
  Integration: 36 → 37. OpenAPI: 97 → 103 handlers.
- See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#0100--2026-05-25).

## 2026-05-25 — PAS Axum v0.9.0: recurring appointment series

- **PAS Axum v0.9.0** — the recurring appointment release. New
  `AppointmentSeries` aggregate + `RecurrenceRule` (RFC 5545 subset:
  daily/weekly/monthly, INTERVAL, BYDAY for weekly, COUNT|UNTIL
  termination, cap 200 occurrences). Five new endpoints
  (`/api/appointment-series` × 4 + per-patient list).
- New migration `m20260526_000003_appointment_series` adds the
  `appointment_series` table + `series_id` column on `appointments`.
- Series create is **atomic** — a single per-patient overlap on any
  occurrence rolls back the whole transaction. Cancel cascades through
  the appointment state machine (touches only `Proposed` / `Booked`
  rows; leaves terminal statuses alone).
- New outbox events `AppointmentSeriesCreated` / `AppointmentSeriesCancelled`.
- 15 new lib tests + 2 new integration tests. Lib total: 332 → 347.
  Workspace totals: 347 PAS lib + 9 patient-administration-system-frontend csrf = **356 passing**.
  Integration: 34 → 36.
- See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#090--2026-05-25).

## 2026-05-25 — PAS Axum v0.8.0: SMS letter channel

- **PAS Axum v0.8.0** — the SMS letter channel release.
  `DeliveryChannel::Sms` has been declared but undelivered since v0.1;
  v0.8 wires it via a new `SmsProvider` trait + two first-party
  implementations (`NoopSmsProvider` default; `LogSmsProvider` for
  dev). When the provider reports `is_enabled()`,
  `CommunicationService::generate_letter` auto-dispatches the SMS to
  the patient's first Phone telecom and flips the letter row to
  `Sent` (or `Failed` on error) with corresponding audit entries.
- New env var `PAS_SMS_PROVIDER` (`none` / `log`, default `none`).
  Unknown values fall back to `none` with a startup `warn!` so a typo
  can't accidentally enable auto-send.
- 4 new lib unit tests + 1 new integration test. Lib total: 328 → 332.
  Workspace totals: 332 PAS lib + 9 patient-administration-system-frontend csrf = **341 passing**.
  Integration: 33 → 34.
- See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#080--2026-05-25).

## 2026-05-25 — PAS Axum v0.7.0: OpenTelemetry OTLP exporter

- **PAS Axum v0.7.0** — the OpenTelemetry release. The `OTLP_ENDPOINT`
  env var has been documented since v0.3.1 but unwired; v0.7 actually
  wires it. When set, the PAS now exports every `tracing` span to the
  configured OTLP collector (HTTP/protobuf transport via reqwest — no
  tonic). Service name comes from `OTEL_SERVICE_NAME` (default
  `pas-axum`). When unset, behavior is unchanged from v0.6 (fmt layer
  only). Setup failures are non-fatal — server still boots, observ-
  ability falls back to local-only.
- Four crates reintroduced (`opentelemetry`, `opentelemetry_sdk`,
  `opentelemetry-otlp`, `tracing-opentelemetry`) — all on the 0.27/
  0.28 series.
- 3 new lib unit tests. Lib total: 326 → 328. Workspace totals: 328
  PAS lib + 9 patient-administration-system-frontend csrf = **337 passing**.
- See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#070--2026-05-25).

## 2026-05-25 — PAS Axum v0.6.0: HL7 v2 batch envelope

- **PAS Axum v0.6.0** — the HL7 v2 batch release. New endpoint
  `POST /api/hl7/v2/batch` accepts the standard `FHS`/`BHS`/`BTS`/`FTS`
  envelope around up to 1000 ADT messages, dispatches each one
  independently to the matching single-message handler, and returns one
  batch ACK envelope with a per-message MSA inside. Lets a sender ship
  end-of-day batches, backfills, or migration loads in one transmission.
- MLLP listener routes any payload starting with `FHS` or `BHS` to the
  new endpoint — no separate listener required.
- New `src/hl7v2/batch.rs` carries `Batch`, `parse_batch`,
  `encode_batch_ack`, `looks_like_batch`, `MAX_BATCH_MESSAGES = 1000`.
- Lib tests 315 → 326 (+9 batch parser/encoder + 2 MLLP routing).
  Integration 32 → 33. Workspace totals: 326 PAS lib + 9 patient-administration-system-frontend
  csrf = **335 passing**.
- See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#060--2026-05-25).

## 2026-05-24 — PAS Axum v0.5.0: outbox dead-letter queue

- **PAS Axum v0.5.0** — the outbox dead-letter release. Bounds the
  dispatcher's retry behavior so a chronically-failing peer can no
  longer pile up retries forever. Two new admin endpoints
  (`GET /api/admin/outbox/dead-letters`, `POST /api/admin/outbox/dead-letters/{id}/replay`)
  let an operator review and replay events that got dead-lettered.
- New migration `m20260525_000002_outbox_dlq` adds three retry-tracking
  columns to `outbox_events` and creates the `outbox_dead_letters`
  table. Existing rows back-fill cleanly with `retry_count = 0`.
- New env var `PAS_OUTBOX_MAX_RETRIES` (default `10`).
- Lib tests 314 → 315; integration tests 31 → 32. Workspace totals:
  315 PAS lib + 9 patient-administration-system-frontend csrf = **324 passing**.
- See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#050--2026-05-24).

## 2026-05-24 — PAS Axum v0.4.0: HL7 v2 ADT lifecycle

- **PAS Axum v0.4.0** — the ADT-lifecycle release. Adds three new HL7 v2
  message types that close the obvious "update / undo" gap in the
  inbound surface:
  - `ADT^A08` (update patient information) → `POST /api/hl7/v2/update`.
    Merges the inbound PID over the existing patient row, preserving
    fields PID doesn't carry (`mpi_id`, `additional_names`, `deceased*`,
    `emergency_contacts`, `marital_status`, `created_at`).
  - `ADT^A11` (cancel admit) → `POST /api/hl7/v2/cancel-admit`. Releases
    the bed assignment, flips the bed to `Cleaning`, moves the encounter
    to `Cancelled`.
  - `ADT^A13` (cancel discharge) → `POST /api/hl7/v2/cancel-discharge`.
    Reinstates the most-recently-discharged admission to its original
    bed if still free; fails with AE if the bed has been taken.
- MLLP listener routes the three new message types; outbound
  `Hl7v2MllpPublisher` relays them when configured (source-gated so
  REST-driven edits don't boomerang to the EMR).
- New domain event `EncounterDischargeCancelled`.
- 6 new lib unit tests + 3 new integration tests. Workspace totals: 314
  PAS lib + 9 patient-administration-system-frontend csrf = **323 passing**.
- See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#040--2026-05-24).

## 2026-05-24 — patient-administration-system-frontend v0.1.0 + repo unification

- **patient-administration-system-frontend v0.1.0** cut — first release of the Loco-rs front-end.
  Dashboard, patient/ward/RTT pages, three write flows (admit/book/letter)
  proxying through the PAS Axum API, CSRF middleware on every POST,
  HTMX live-refresh, Lily Design System markup throughout. 9 csrf unit
  tests + 13 dashboard smoke tests. See
  [`patient-administration-system-frontend/CHANGELOG.md`](patient-administration-system-frontend/CHANGELOG.md#010--2026-05-24).
- **CSRF security audit** (T7.37) — double-submit-cookie pattern with
  `SameSite=Strict; HttpOnly`. Production HTTPS deployments set
  `PAS_COOKIE_SECURE=1` to add the `Secure` flag.
- **Dep audit** — removed unused dev-deps (`mockall`, `tokio-test`) from
  the PAS Axum crate; removed unused direct deps (`tera`, `tracing`,
  `tracing-subscriber`) and dev-deps (`tokio-test`, `tempfile`) from
  patient-administration-system-frontend.
- **Unified git repo** — the workspace root is now itself a git repo, and
  the `patient-administration-system-rust-crate/` history was merged in
  via `git subtree`. One repo for the whole workspace; `git log` shows
  every commit from the initial v0.1 PAS implementation forward.

PAS Axum bumped to **v0.3.4** to capture the dev-dep cleanup. No
behavior change — pure hygiene. See
[`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#034--2026-05-24).

## 2026-05-23 — Cargo workspace promotion + v0.3.3

- **Cargo workspace** created at the project root with three members:
  `patient-administration-system-rust-crate`,
  `patient-administration-system-rust-crate/migrations`, and the new
  `patient-administration-system-frontend` sibling. Single shared `Cargo.lock` + `target/`.
- **PAS Axum v0.3.3** released alongside — the "Lily + workspace
  release". Adopted Lily Design System headless markup across the
  dashboard templates. See
  [`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md#033--2026-05-23).
- **patient-administration-system-frontend** scaffolded as a sibling Loco-rs 0.14.1 app
  (unreleased at this point — see today's v0.1.0 entry).

For PAS Axum's full release history (v0.1.0 → v0.3.3) see
[`patient-administration-system-rust-crate/CHANGELOG.md`](patient-administration-system-with-rust/CHANGELOG.md).
