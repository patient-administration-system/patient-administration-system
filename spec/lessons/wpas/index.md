# Lessons: the Welsh Patient Administration System (WPAS, WelshPAS)

Researched 2026-11-25. This page goes deeper than, and in places corrects, [`spec/compare/nhs-wales-dhcw-pas/`](../../compare/nhs-wales-dhcw-pas/index.md) (2026-11-09), which read one e-learning page whose content was behind a sign-in. It is research and advice: it changes no requirement. The tasks in it are **proposed** (`WPAS-10` onward) and are not in `tasks.md` until someone puts them there.

How far to trust a statement:

| Mark | Meaning |
|---|---|
| **[P]** | Read in a primary source (Digital Health and Care Wales, Welsh Government, a health board, Audit Wales, the published FHIR package) |
| **[S]** | Seen only in a search summary or a secondary source; check it before relying on it |
| **[C]** | Read in this repository's code on 2026-11-25; not run |
| **[I]** | My inference |

## The short answer

1. **Do not try to replace WPAS. Work beside it.** WPAS is the record of appointments, waits and stays in six of the seven Welsh health boards. Moving a slice of one board's records from one WPAS instance to another took about five years longer than planned and cost £3.3 million [P]. What WPAS's published surroundings do not show is two-way conversation with the patient: the NHS Wales App showed an appointment but could not change or cancel it when last described, in November 2025 [P]. That is this project's strongest ground.
2. **Four faults must be fixed before any WPAS feed is connected** [C]. People are matched on an identifier's value with its issuer ignored, so one board's hospital number could select, or merge, another board's patient. An appointment booked by another system's HL7 message can never be moved or cancelled by that system. An inbound cancel is always recorded as the patient's. And a no-show cannot be received. All four matter for any external PAS, not only WPAS.
3. **The Welsh waiting-time rules this project was waiting for are published** [P]. NEW-16 says only the 2017 version was found. Welsh Government's *Guidelines for the management of Referral to treatment waiting times, April 2025* is public. NEW-16 is no longer blocked on finding the text; it still needs a person to sign the rules off.
4. **The Welsh FHIR package now names every board's PAS identifiers and WPAS's own code lists** [P]. Version 2.6.1 has 56 PAS identifier systems and four WPAS code systems. Our validator is pinned to 2.4.0 [C].
5. **The reply link should tell a Welsh patient what cancelling does to their wait.** Under the April 2025 rules a patient's cancellation resets the clock, and a second puts them at risk of removal [P]. We ask "Are you sure?" without saying so.

## What WPAS is

### History

| When | What | Source |
|---|---|---|
| Undated | *Myrddin* "has been developed into WPAS", supplied by the NHS Wales Informatics Service (NWIS) | Swansea Bay FOI 20-J-035, 2020 [P] |
| April 2004 | The installation date Powys gives for its WelshPAS | Powys FOI attachment, March 2025 [P] |
| 2015 to July 2023 | Betsi Cadwaladr's three PASs merged into one WelshPAS instance | DHCW, 2023 [P] |
| April 2021 | NWIS becomes Digital Health and Care Wales (DHCW) | [S] |
| 2022 to 2025 | DHCW plans "WRAPPER", a national repository of spells, events and pathways "with an Open FHIR API", and the design of a single all-Wales WPAS instance | DHCW IMTP 2022-25 [P] |
| November 2022 | Velindre Cancer Centre takes WPAS for its PAS functions; CaNISC is decommissioned in 2025 | DHCW evidence, January 2026 [P] |
| May 2025 | Bridgend's data moves from Swansea Bay's WPAS to Cwm Taf Morgannwg's | DHCW committee, February 2026 [P] |
| October 2025 | Hospital waiting-list and appointment details appear in the NHS Wales App for records from 31 October 2025 | GP practice notice [P] |
| April 2026 | Welsh Government escalates DHCW to Level 4 for programme delivery and governance | Welsh Government, May 2026 [P] |

**No replacement of WPAS was found.** Powys said in 2025 that it has no plans to replace it [P]. I found no later news of WRAPPER or of the single national instance, so treat both as plans whose status is unknown. The national repository role now appears to sit with the National Data Resource (NDR) and its Care Data Repository [I].

### Size and shape

- Used in **six health boards and Velindre**; Cardiff and Vale runs its own Patient Management System (PMS) [P], developed in-house [S]. WPAS is **several instances, one per organisation**, not one system: the FHIR package has a `Device` called "Welsh PAS (ABUHB Instance)" [P].
- Over 20,000 daily users, up to 480,000 clinic appointments and 80,000 inpatient episodes a month [P]. DHCW called it the largest IT system in NHS Wales, at 2.6 billion transactions a year in 2023 [P].
- Registered users in 2023-24: Swansea Bay 17,005; Betsi Cadwaladr 10,293; Hywel Dda 10,237; Cwm Taf Morgannwg 9,099; Aneurin Bevan 2,871; Powys 2,035; Velindre 1,113 [P].
- **Functions:** referrals and their electronic prioritisation, waiting lists and RTT pathways, clinics and outpatient attendance, admissions, bed management, theatres, emergency department attendance, maternity, clinical letters, medical records, cancer tracking and multidisciplinary meetings [P].
- **Emergency care is leaving it.** Boards that use WPAS for emergency care are intended to move to a new module in the Welsh Clinical Portal; some are considering commercial products instead [P]. Cancer care records moved to the Portal, with WPAS keeping the administration [P].
- **Technology is not established.** I found no public statement of its language, database or hosting. Software licences that support it were renewed through a reseller in November 2024 [P]. Do not guess.

### What it is joined to

WPAS is a hub. Each row was found named in a public source; the message formats mostly were not.

| Joined to | What passes | Evidence |
|---|---|---|
| Master Patient Index (MPI) | WPAS is "a key source of demographic data"; the index holds each system's local number for a person. Queries were IHE PIX and PDQ over SOAP and HL7 v2.5 in the old NWIS catalogue | [P], catalogue since archived as out of date |
| Welsh Clinical Portal (WCP) | Patient lists | [P] |
| Welsh Patient Referral Service (WPRS) and the Clinical Communications Gateway (WCCG) | GP e-referrals in; consultants prioritise, return or redirect | [P]; a direct load into WPAS is not confirmed |
| NHS Wales App, through the NDR | Appointments and referrals as FHIR messages (`appointment-new`, `-update`, `-cancel`, `servicerequest-new`, `-update`, `-cancel`) | The codes [P]; the path from WPAS [I] |
| Maternity systems (BadgerNet) | National ADT feeds from the NDR; "standard WelshPAS integrations messages" requested, and a way to register a newborn in WelshPAS | [P] |
| National PROMs platform | A SOAP event when a patient reaches a milestone | [P], archived catalogue |
| SIGNAL (Swansea Bay ward flow) | A **web service** that returns demographics for a hospital number; live ADT was still planned in 2024 | [P] |
| Hybrid mail, Patients Know Best, eye care lists, theatres, cardiology | Demographic and appointment feeds, one at a time, through DHCW's request queue | [P] |

Connections run through DHCW's **Integration Hub**: about 300 separate flows between over 100 systems, on a bought-in platform being replaced by a cloud-native one that aims to halve them. In February 2026 the new platform was in private beta, with its first live flow due that month [P]. NHS Wales integration carries about 200 million messages a year [P]. **So the practical counterparty for a feed is the DHCW integration team and the health board, not "the WPAS API"** [I].

A 2026 list from Hywel Dda shows how this works in practice: nine requests, numbered by DHCW, with states such as "Accepted by DHCW" and "Cancelled". One was raised in July 2023 and is marked accepted and still awaiting delivery in April 2026 [P]. Plan for years, not weeks.

## Lessons

### From what WPAS does well

1. **One record per organisation, shared by every desk.** Staff praise after the Betsi Cadwaladr merger was about this: what happened in one hospital is visible in the next [P]. Our `enquiry` and `work_queue` modules are the same idea and worth finishing (TSC-1 has no page yet).
2. **An event code on every step.** WPAS has 70 pathway event codes in the package. They separate things we merge: *hospital cancellation*, *could not attend*, *did not attend*, *refusal of a reasonable offer*, *reasonable appointment offered*, *no reply within 3 weeks*, *active monitoring started*, *treatment today*, *reinstatement on pathway*, *pathway created during migration* [P]. I know of no better public list of what a Welsh booking desk needs to record.
3. **Sorting and filtering lists is the feature users name** [P]. Not cleverness: a waiting list that can be grouped, filtered and ordered by many columns. Ours are returned in the order people joined.
4. **Once for Wales, then local.** National codes with a local second character or a local sub-specialty code. Our profiles (`PAS_SUSPICION_PROFILE`) already work this way; waiting-time rules and outcome codes should too.

### From where it struggles

5. **The cost of an instance boundary.** Bridgend: planned for 2020, live 16 to 19 May 2025, £3.3 million, with a warranty period to September. DHCW's own lessons were earlier review of programme structure, better test environments, and **inconsistent data standards between two copies of the same product** [P]. A multi-organisation model with identifiers scoped to their issuer is cheap now and very expensive later.
6. **Duplicate registration is a workflow fault, not only a matching fault.** Hywel Dda's auditors found persistent duplicates, 59% of them from emergency and minor injury units, with monthly name-and-number reports having "little impact" [P]. A report after the event does not fix a desk under pressure; a search that must precede creation does.
7. **Saying that a record was checked.** Auditors found WPAS could not record that an emergency attendance had been *validated*, and although it keeps an audit trail of changes, the reports requested could not be supplied [P]. Keep the validation as data (who, when, what they confirmed), and make the audit trail answerable by a manager without a database administrator.
8. **A flag that is set by hand will be reported instead of the fact.** In the same audit, reporting ran off a selected breach flag rather than the time in department [P]. Derive it, as we do for `early_release` and `silent_miss`.
9. **The screen can show a wait the patient does not know about.** Patients see list status in the App only since late 2025, and only for records from 31 October 2025 [P].
10. **The returns drive the fields.** A referrals data set due October 2024 was still not fully implemented a year later because "the necessary system changes" were not made [P]. A PAS that produced the Welsh returns correctly, with tests, would be unusually useful.

## Assessment of this project against the Welsh setting

### Strong already

Two-way text, WhatsApp and reply links with single-use tokens; Welsh and English templates that must both exist; quiet hours and opt-out at one choke point; the reminder ladder with a logged attempt per step; standby and rebooking offers; waiting-list validation campaigns that a person confirms; PIFU; interpreter and reasonable-adjustment records; suspected-cancer clocks that never pause; hazard log; fairness measurement; `If-Match` with `412` and `428`, which is exactly what DHCW's own API standard asks for [P][C].

### Faults to fix before any external PAS feed [C]

| # | Finding | Where | What could happen |
|---|---|---|---|
| F1 | A person is matched when **any identifier's value equals** the first repetition of PID-3. The issuer (PID-3.4) and type (PID-3.5) are dropped, and a new person is stored as type `MRN` with no system. No date of birth or name is compared | `handlers_hl7v2/mod.rs` `dedup_or_create_person`, `person_has_identifier_value`; `pid_translation.rs` `extract_mrn_from_pid` | Two boards' numbers collide and a message about one patient is applied to another: wrong reminder, wrong letter, a confidentiality breach |
| F2 | **Merge (A40) uses the same match** for the record to be merged away | `adt_changes.rs` `merge` | Two different people are merged |
| F3 | `SIU^S12` does not store the sender's appointment id (SCH-1). `S13`, `S14` and `S15` need **our** UUID in SCH-2 | `scheduling.rs`, `pid_translation.rs` `parse_sch` | An appointment made by WPAS can be received but never moved or cancelled. The patient is reminded of an appointment that has moved |
| F4 | An inbound `S15` is always recorded as `PatientRequest` | `scheduling.rs` `schedule_cancel` | A hospital's cancellation is blamed on the patient. Under Welsh rules that is the difference between no effect and a clock reset |
| F5 | `SIU^S26` (no-show), `S17` (delete) and `ADT^A31` (update person) are refused; we *send* S26 | `listener.rs` | Attendance stays "booked"; demographic corrections bounce |
| F6 | `S12` refuses any overlap for the patient | `scheduling.rs` | A real pair of overlapping WPAS appointments loses the second one |
| F7 | `S12` sets no schedule, place or clinician | `scheduling.rs` | A reminder cannot say where to go |

F1 and F2 are the ones that matter most: they are patient-safety faults in general, and certain to bite where seven organisations issue their own numbers. FR-198 already does this correctly in the *outbound* direction.

**Since then (2026-12-18):** F1 and F2 are fixed (FR-257, queued as WPAS-23) and F4 (FR-258, WPAS-25). F3 and the scheduling half of F5 are fixed (FR-259, WPAS-24); `ADT^A31` is taken (FR-260, WPAS-28); F6 and F7 are fixed as far as FR-279 says (2026-12-23, WPAS-27). The numbers WPAS-10 and WPAS-11 in `tasks.md` are other work, not the proposals below.

### Gaps in waiting times [C] against the April 2025 rules [P]

| Rule (paragraph) | Here today |
|---|---|
| Clock starts on **receipt** in the health board (48, 68) | `RttService::start` always starts "now"; a receipt date cannot be given |
| Four outcomes: continue, **reset**, stop, **new clock** (115) | `started`, `paused`, `resumed`, `stopped`. No reset, no link from a stopped clock to the new one |
| A patient's cancellation with notice, up to the appointment time (**CNA**), resets the clock; the second in a pathway is treated as a DNA (104 to 107) | Not held. `cancelled_by = patient` exists, so it can be derived |
| DNA: removal, unless the consultant decides otherwise, with at most two resets (109 to 113) | No-show makes work for a person. Keep that: see below |
| Hospital cancellation never affects the clock (119) | `cancelled_by = provider` exists; F4 corrupts it for inbound messages |
| NHS transport that did not arrive is a **hospital** cancellation (111) | `transport_failed` exists but is not tied to attendance |
| Adjustment for unavailability: none under two weeks, the whole period from two to six, removal beyond six, for social or medical reasons, per stage (148 to 154) | `pause` and `resume` with free text and no limit |
| Reasonable offer: at least **two** dates, **more than two weeks** ahead (97) | Rebooking offers up to three, from **24 hours** ahead |
| Declining a short-notice offer is **not** a refusal (90) | Standby `declined` has no effect on waits, which is right. It is not stated or tested |
| Two phone attempts on different days, one outside Monday to Friday 9 to 5, then a letter; every attempt auditable (87, 89) | The ladder logs attempts; it does not check this pattern |
| Direct-booking letters at least 10 working days before (100) | The working calendar (TSC-3) can do it; no rule does |
| Everyone under 18, and others at a disadvantage, is "vulnerable": the pathway stays open until a clinician decides (110) | No marker found |
| Removal: tell the patient **and the referrer**, with reasons and the way back, and keep the trail (139) | Patient yes; referrer is PCC-4, open |
| 26 and 36 weeks; active wait in **days** (2; DSCN 2025/07) | `DEFAULT_BREACH_WEEKS = 18`, the English figure; whole weeks |
| Stage 1 to 4: new outpatient, diagnostic or therapy, follow-up or decision, treatment (DSCN 2025/07) | Not held |

### Gaps in codes and returns

- **Not found as coded fields** on schedules, referrals or pathways [C, by text search]: treatment function, main specialty, sub-specialty, site code, provider organisation code, clinic code. (A clinician's role carries a free `specialty`.) Every Welsh return needs most of them.
- **RTT weekly patient target list** (DSCN 2025/07, from April 2025): an open-pathway snapshot at midnight on Tuesday, due noon Wednesday [P]. We lack stage, priority type in Welsh values, treatment function, sub-specialty, site and pathway identifier.
- **Planned care outpatient activity** (DSCN 2026/05, in force from 1 July 2026, first return 20 August 2026) [P]. Attendance maps cleanly: `01` seen is `fulfilled`, `02` cancelled for the patient is `cancelled` by patient, `03` did not attend is `no_show`, `04` hospital cancellation is `cancelled` by provider. **Outcome of attendance** (added to follow-up list, PIFU, see on symptom, discharged with advice and so on) is not held. Outcome `04`, "no decision made, clinical review needed within 10 working days", is a ready-made work item for TSC-1 with TSC-3's calendar.
- **Planned care referrals** (DSCN 2024/11; boards expected to report by April 2026) [P]. Outcome and date of triage, source of referral, referrer priority, request type. We have triage outcomes and a source list of `gp`, `e-rs`, `internal`, `epr`; `e-rs` is England's. Welsh sources include optometrist, allied health professional, screening and self-referral.
- **Pathway identifier length differs by return:** 24 characters in the cancer data set, 20 in the target list [P]. Store it as text with its scheme.
- **The NHS Wales Data Dictionary is moving**: 4.25 is the last version on the present site [P]. Links to `datadictionary.wales.nhs.uk` in this repository will age; cite the DSCN beside them.

### Corrections to what this repository says

| Where | It says | Now |
|---|---|---|
| `tasks.md` NEW-16, `plan.md` §8 | Only version 7 (2017) of the RTT rules was found | The April 2025 guidelines are public |
| `plan.md` §7 | The newest Wales FHIR package found is 2.4.0 | 2.6.1 is listed as latest |
| `api/fhir/r4.rs` | `Appointment.basedOn` is not built because the model does not carry its referral | The column `appointments.referral_id` has existed since migration 27; the Rust model is what lacks it |
| `spec/compare/nhs-wales-dhcw-pas` | Cancer tracking: none | Built since (WPAS-1 to WPAS-9) |

## How this project could work with WPAS

### The choices

| Model | What it means | Advice |
|---|---|---|
| **A. Companion** | WPAS stays the record. This PAS takes a feed, talks to patients, gives staff a work queue and measures fairness. Changes go back through a person, later an API | **Do this first** |
| **B. Regional centre** | A centre treating several boards' patients uses this PAS for its own list, and takes referrals from each board's WPAS | Second. Welsh rules expect regional centres to hold and report their own lists in time (170) [P], and it uses issuer-scoped identifiers properly |
| **C. Peer PAS** | Runs as an organisation's PAS, as Cardiff and Vale's PMS does, and feeds the national architecture | Only with a board that wants it. Needs the MPI, WDS or Care Data Repository, WPRS, the App, the returns and Welsh reference data |
| **D. Migration target** | Import from WPAS and replace it | Not now. See lesson 5 |
| **E. Screen automation or database reads** | Robots on WPAS screens, or queries on its tables | **No.** No contract, breaks on every release, and bypasses WPAS's audit trail |

One honest headwind: DHCW's target architecture counts over 1,400 digital systems in NHS Wales and wants fewer [P]. The case for a companion must be that it **removes** things (a separate text-reminder contract, a validation spreadsheet, a portal) and follows national standards, not that it is one more.

### Why the companion fits

| Need in Wales | WPAS and around it | This PAS |
|---|---|---|
| Patient changes or cancels | The App signposts to a contact team [P, November 2025]; boards use separate suppliers for texts and portals [S] | Reply, reply link, rebooking offer, staff call task |
| Fill a released slot | Not found | Standby offers in time order |
| Validate a waiting list | Boards run text and letter campaigns [S] | Campaigns with a person's decision and a separate count |
| Same service in Welsh | Betsi Cadwaladr's texts offer either language [S]; others not checked | Both languages required per template, **once the Welsh is reviewed** |
| Who misses out | National dashboards | Privacy-safe outcome counts by language, deprivation and time of day |

### Who owns what

The rule that makes a companion safe: **each fact has one master, and a copy never overwrites its master.**

| Fact | Master | The other side |
|---|---|---|
| Demographics, NHS number, GP, death | WDS or Care Data Repository, through `person-service` | Read only |
| Local hospital number | That board's WPAS | Held with its issuer |
| Appointment: exists, when, where, status | WPAS | A replica here, marked `external` |
| Clinic templates, slots | WPAS | Read if offered; offers are requests, not bookings |
| Referral, pathway, RTT clock | WPAS | Show WPAS's figure; our own calculation is for comparison only |
| Contact attempts, replies, message delivery | This PAS | Sent as a summary, if wanted |
| Message consent and channel preference | **To be agreed.** One master, or a patient's STOP is lost in the other system | |
| Communication needs, interpreter, adjustments | **To be agreed** with the board | |
| Barriers, support flags, work items | This PAS | Not sent |

### The flow

```mermaid
sequenceDiagram
    participant W as WPAS (record)
    participant H as DHCW Integration Hub
    participant P as This PAS (companion)
    participant S as Booking staff
    participant T as Patient
    W->>H: appointment booked, changed, cancelled
    H->>P: HL7 v2 SIU or FHIR message
    P->>P: match by issuer and number, check, keep, then ACK
    P->>T: reminder in Welsh or English
    T->>P: "I can't come"
    P->>T: "We have passed this on" (not "cancelled")
    P->>S: work item: cancel in WPAS
    S->>W: cancels, recorded as could not attend
    W->>H: appointment cancelled
    H->>P: the change comes back
    P->>P: request confirmed, work item closes
    P->>T: "Your appointment is cancelled"
```

The important step is the last one. A change asked for here is a **change request** with states `requested`, `with_staff`, `confirmed` (WPAS said so), `declined` and `overdue`. The patient is told it happened only when WPAS says it happened. If WPAS offers a write API later, only the middle changes.

### What the feed must do

1. **Identify by issuer and value.** Use the published systems and OIDs (below). An unknown issuer is refused and kept for a person, never matched on value alone.
2. **Check before linking.** Number plus date of birth at least; a mismatch is a work item, not a guess.
3. **Keep the sender's ids:** appointment, referral link and pathway identifiers, unique per issuer.
4. **Survive disorder.** Duplicates (HUB-2 has this), out-of-order changes, a cancel before its booking, a change to an appointment never received.
5. **Notice silence.** No messages in working hours is an alarm, and **reminders stop**: a reminder built from a stale copy is worse than none.
6. **Reconcile nightly** against an extract: counts per clinic and day, then differences, as work items.
7. **One sender per clinic.** Before we text a clinic's patients, whatever texts them now is switched off for that clinic, and the switch is recorded.
8. **Start quiet.** Shadow first: receive, match, reconcile, send nothing.

### Standards to speak

**HL7 v2** is what such feeds usually carry [I]: Swansea Bay's SIGNAL and Hywel Dda's hybrid mail name ADT and an HL7 feed [P]. WPAS's own message profile was not found, so ask for it. Our MLLP listener takes 17 ADT events and SIU S12 to S15.

**FHIR R4** is the national direction: WHC/2023/018 makes FHIR a foundational standard [S], and DHCW's API standard says APIs MUST conform to R4 where a profile exists [P]. From package `fhir.r4.wales` 2.6.1 [P]:

| Use | System |
|---|---|
| Patient at a board's PAS | `https://fhir.<board>.nhs.wales/Id/pas-identifier` |
| Appointment | `.../Id/pas-event-identifier` |
| Link across appointment, encounter and referral | `.../Id/pas-link-identifier` |
| Pathway | `.../Id/pas-upi-identifier` |
| Place, practitioner, sub-specialty | `.../Id/pas-location-identifier`, `pas-practitioner-identifier`, `pas-sub-specialty-code` |
| NHS number | `https://fhir.nhs.uk/Id/nhs-number` (already ours) |
| WPAS code lists | `https://fhir.nhs.wales/CodeSystem/WPASEventType`, `WPASAdmitSource`, `WPASReferralSource`, `WPASSourceAdmission` |

`<board>` and the patient-number OID, all under `2.16.840.1.113883.2.1.8.1.3`: `abuhb` .139, `bcuhb` .109, `cavuhb` .140, `ctmuhb` .126, `hduhb` .149, `pthb` .170, `sbuhb` .108, `vunhst` .310. Swansea Bay's entry also lists the bare `108` and Velindre's the bare `131`, so short codes are probably what HL7 v2 carries in PID-3.4 [I]. **Confirm; do not derive one from the other: Velindre's differ.**

The package's own example appointment carries the event identifier, a `WPASEventType` code as `serviceCategory`, a national specialty and a local sub-specialty, and the practitioner, patient and place as participants [P]. Ours carries the patient, the practitioner and the slot [C].

Two cautions. The WPAS lists are labelled "application specific and not owned or maintained by Data Standards Wales", and the App's message events "not a data standard": import them as a **mapping profile**, never as enums in the domain. And the Care Data Repository grades patients `gold` (from the Welsh Demographic Service) or `silver` (one PAS identifier, kept in step by PAS messages) [P]: `person-service` should keep where an identity came from.

### Against DHCW's API standard [P]

| It asks | Here [C] |
|---|---|
| FHIR R4 where a profile exists | R4 reads of three types; R5 otherwise |
| `If-Match`, `412`, `428` | Yes |
| Token paging | Cursor paging, yes |
| OpenAPI 3 in source control | Yes |
| One error format | RFC 9457 problems; `OperationOutcome` for FHIR |
| OAuth 2.0 and OIDC; signed client assertions for highly sensitive data; tokens under an hour | PASETO service tokens that may do anything (TSC-5). A gateway or an adapter is needed |
| `Deprecation` and `Sunset` headers, six months' notice | None found |
| Synthetic data only in sandbox | Yes; the development data are invented |

### Into the national services

- **NHS Wales App (NEW-12):** the six message events and the R4 profiles give a draft contract to test against. As a **companion** we should not send appointments at all, because WPAS already does and the patient would see two. As a regional centre or peer PAS we would.
- **Emergency care:** target the Welsh Emergency Care Data Set's FHIR messages (`uec-arrival`, `uec-triage`, `uec-discharge`, draft) and not WPAS's emergency module, which is being replaced.
- **Referrals:** let WPRS stay the front door. Receive its outcome; never become a second referral inbox.
- **PROMs (NEW-13):** unchanged; WPAS already triggers it, so a companion must not.

## The waiting-time rules and this project's values

The April 2025 rules and our rules meet at one hard point. The guidance removes a patient who does not attend, or does not answer within four weeks, unless a clinician decides otherwise (95, 109). We say **a miss triggers contact, never discharge**, and that no list removal is automatic.

These can both hold, and should:

1. The PAS **never removes or resets by itself.** It shows what the guidance provides, the paragraph, and whether its conditions are met (attempts made, letter sent, notice given).
2. A **named person** records one of the four outcomes and, for a removal or reset, who was told and how. "Removed" needs both the patient and the referrer told.
3. A vulnerable patient or a child cannot be removed until a clinician's decision is recorded.
4. An appointment whose offer was not reasonable (fewer than two dates, or under two weeks' notice) or whose letter went late **cannot be recorded** as a refusal, and the screen says why. Here the PAS protects the patient: it has the evidence and WPAS may not.
5. Removals and resets are counted apart from treatment, by language and deprivation, under the existing small-number rules.

Support only (NFR-11) is untouched: none of this orders or withholds anything. And it is a genuine reason for a board to want the companion, because paragraph 87 requires every contact attempt to be recorded and auditable, and ours are.

**Tell the patient first.** Paragraph 82 asks that a patient who books on a platform is told the consequences of a change, and 105 that a reset is communicated. The reply link's confirm step should show a short configured sentence, in both languages, *before* they cancel, with "Change the time instead" beside it. Wording needs a service owner, a fluent Welsh reviewer and an equality check: it must inform, not frighten someone out of cancelling.

## Proposed tasks

In order. Sizes as in `tasks.md`. **N** = needs nobody outside; **D** = needs DHCW or a board; **R** = needs a named person to sign rules.

| Proposed | Size | What | Acceptance | Needs |
|---|---|---|---|---|
| **WPAS-10** | M | **Match people by issuer and value (F1, F2).** Read every PID-3 repetition with its assigner and type; a configured map of assigners to systems; an unknown or missing assigner is refused; date of birth must agree; the same for MRG | Two people with the same number from two issuers stay apart on A01, A28, SIU and A40 (tests); a mismatch makes a work item; hazard row added | N |
| **WPAS-11** | M | **External appointments (F3 to F7).** `external_ids` (issuer, kind, value, unique); S12 to S15, S17 and S26 find by the sender's id; who cancelled is read from the message, unknown if not given; place and clinic kept; an overlap from an external master is kept and flagged | A booking made, moved, cancelled or missed elsewhere ends in the right state with the right party (golden tests); a cancel is never attributed to the patient without evidence | N |
| **WPAS-12** | M | **Authority.** Each schedule is `local` or `external:<issuer>`. A change to an external appointment makes a change request and a work item, and applies only when the master confirms | No route (REST, FHIR, HL7, reply, rebooking, standby) changes an external appointment directly (one test over all routes) | N |
| **WPAS-13** | S | **Feed health.** Last message per issuer, an alarm on silence in working hours, sends held while stale | A stale feed sends no reminder and says why (test); runbook row | N |
| **WPAS-14** | S | Move the validator to `fhir.r4.wales` 2.6.1; publish the PAS identifier systems and `basedOn` in R4 reads | `scripts/validate-fhir.sh` passes against 2.6.1 | N |
| **NEW-16** | M | **Welsh RTT rules**, now from the April 2025 text: receipt date, reset, new clock, adjustments with limits, days, stages, as a *profile* beside an English one (NFR-26) | A worked example per paragraph above; nothing resets or removes without a named person | R |
| **WPAS-15** | S | **Say what cancelling does** on the reply link and in the text reply, per profile, in each language | No profile text, no sentence; both languages or neither (test) | R |
| **WPAS-16** | S | **Reasonable-offer evidence** on each offer (how many dates, how far ahead); a declined standby offer can never count as a refusal | Both tested | N |
| **WPAS-17** | M | **Outcome of attendance** (list, PIFU, see on symptom, refer, discharge) from a profile; outcome `04` makes a 10-working-day work item | Every code of DSCN 2026/05 accepted in the Welsh profile; unknown refused | R |
| **WPAS-18** | M | **Coded organisation, site, specialty and treatment function** on schedules, referrals and pathways, from a profile | Drift test as for tumour sites; inventory updated | N |
| **WPAS-19** | L | **Welsh returns as extracts:** target list, referrals, outpatient activity, with a report of what is missing | Fixed-format file matches the DSCN layout (golden test); no value invented for a missing one | R, D to submit |
| **WPAS-20** | S | Nightly reconciliation against a supplied extract; differences become work items | Added, missing and differing rows each make one item | D for the extract |
| **WPAS-21** | S | Waiting-list views: group, filter and sort on several columns, saved per role (joins TSC-7) | Order on screen never changes the order of offers (NFR-11 test) | N |
| **WPAS-22** | M | Ask-before-create: registration requires a search, and a near match must be answered | A duplicate made past a shown match is recorded with who and why | N |

**Not proposed:** maternity, theatres, cancer clinical records and an emergency department module (clinical, or leaving WPAS); screen automation; a full migration tool; a second referral inbox; a demographic master.

**Order.** WPAS-10 and WPAS-11 now, with or without Wales. Then WPAS-12 and WPAS-13, which make a companion possible. NEW-16 and WPAS-15 to 18 as soon as a person will sign the rules. The rest when a board is interested.

## A safe path to a pilot

| Step | What happens | Go on when |
|---|---|---|
| 0. Ask | One board, one specialty. The questions below. DPIA, clinical safety officer, Welsh review | Named people exist |
| 1. Shadow | Feed received; nothing sent; nightly reconciliation | Differences explained for 30 days; no wrong-person match |
| 2. Speak | Reminders for one clinic; the old sender switched off for it; replies make work items | Staff keep up; no reminder for a moved appointment |
| 3. Close the loop | Change requests confirmed by the feed; patients told on confirmation | Overdue requests near zero |
| 4. Offer | Rebooking and standby against slots staff release | Reasonable-offer evidence accepted by the board |
| 5. Integrate | A write API, if DHCW offers one; the App stays WPAS's | Safety case updated |

### New hazards to assess

A clinical safety officer decides the ratings (DTAC-1 has none yet).

| Hazard | Control proposed |
|---|---|
| A message about one person is applied to another (number reused across boards, or a wrong merge) | WPAS-10 |
| A reminder for an appointment that has moved or gone | WPAS-11, WPAS-13; a stale feed sends nothing |
| The patient believes they cancelled; WPAS still expects them, and records a miss and perhaps a removal | Change requests; told only on confirmation; overdue alarm; on a miss, an open request is shown to whoever decides |
| Two systems text the same patient different things | One sender per clinic |
| A patient's STOP is known to one system only | Agree one master for consent |
| A hospital's cancellation is recorded as the patient's | WPAS-11 (F4) |
| Our wait and WPAS's differ and staff act on the wrong one | Show WPAS's; ours labelled a comparison |
| Cancelling wording frightens someone into keeping an appointment they cannot attend | Reviewed wording; offer to change first; measure |

## Questions to ask

**DHCW (Welsh PAS, integration and API platform teams)**

1. Which messages does WPAS send, in what profile and version, and through the Integration Hub or the NDR? Is there an appointment feed (SIU or FHIR) as well as ADT?
2. Is any write accepted (cancel, rebook, outcome, contact preference), or is a person the only route?
3. How are appointments, referrals and pathways identified in a message, and do they survive a reschedule, a merge and a move between instances?
4. What is in PID-3.4 for each instance?
5. What became of WRAPPER? Is the Care Data Repository its successor for appointments and pathways?
6. Is there a sandbox with synthetic WPAS messages? The developer portal says it awaits development.
7. May an open-source project hold the WPAS code lists, and under what licence?
8. Which assurance applies: the Welsh informatics assurance group, DTAC, or both?

**A health board**

9. Who texts and writes to patients today, for which clinics, and when does that contract end?
10. Who may remove a patient or reset a clock, and where is that recorded?
11. What does a booking clerk do, step by step, when a patient texts "can't come"?
12. Which lists do staff keep outside WPAS, in spreadsheets? Those are the real requirements.
13. Which master for consent and communication needs?

**Welsh Government or NHS Wales Performance and Improvement**

14. Is the April 2025 guidance current, and where is the "Additional resources" document it refers to?
15. Does a digital reply count as a CNA when sent, or when staff act on it? That date can decide a patient's clock.

## Limits of this research

- **No one who uses or builds WPAS was asked, and no WPAS screen, manual or interface specification was seen.** Everything about its messages is from neighbours. The e-learning content is still behind a sign-in, which was not tried.
- DHCW's old API catalogue is archived as out of date; it is cited for history. Its newer developer handbook is public but incomplete.
- DHCW's GitHub organisation refused the signed-in account's search (single sign-on) and I did not go round it. Repositories there may hold interface code.
- The FHIR package was read as files; our output was **not** validated against 2.6.1.
- The RTT guidelines were read for the paragraphs cited, not every appendix. This page is not a substitute for them.
- Findings F1 to F7 are from reading code, not from a failing test. "None found" means a text search.
- Cardiff and Vale's PMS, and English providers treating Welsh residents, were not studied. Cost, commercial and procurement questions were not studied.
- Some pages refused automated reading (a trade press article, the HL7 UK blog) and were not used.

## Sources

Read on 2026-11-25 unless marked [S].

**WPAS and DHCW**

- [DHCW public accountability evidence, January 2026](https://www.gov.wales/sites/default/files/publications/2026-03/public-accountability-meeting-evidence-from-digital-health-and-care-wales.pdf)
- [DHCW Programmes Delivery Committee minutes, 5 February 2026](https://dhcw.nhs.wales/about-us/board-committee-and-advisory-boards/portfolio-delivery-committee/meeting-5-february-2026/documents/pdc-minutes-public-05-february-2026/)
- [DHCW annual report 2023-24](https://senedd.wales/media/jkdmsu5w/gen-ld16579-e.pdf), [annual report 2025, mission 2](https://dhcw.nhs.wales/annual-report-2025/performance-overview/mission-2/), [annual report 2026, mission 1](https://dhcw.nhs.wales/annual-report-2026/performance/mission-1/) and [mission 3](https://dhcw.nhs.wales/annual-report-2026/performance/mission-3/)
- [DHCW integrated medium-term plan 2022-25](https://dhcw.nhs.wales/files/papac/54i-dhcw-imtp-2225-to-wg-final-v11pdf/)
- [WelshPAS links up North Wales, July 2023](https://dhcw.nhs.wales/news/latest-news/welsh-patient-administration-system-links-up-north-wales/) and [Betsi Cadwaladr West joins WPAS, June 2022](https://dhcw.nhs.wales/news/latest-news/betsi-cadwaladr-uhb-west-welsh-patient-administration-system-wpas/)
- [Wales Informatics Assurance Group report, 2023-24 Q2](https://dhcw.nhs.wales/files/corporate-governance-files/dgs-2-november-2023/3-4ii-appendix-c-wiag-report-q2-23-24/)
- [DHCW escalation, Welsh Government, May 2026](https://www.gov.wales/digital-health-and-care-wales-oversight-and-escalation-framework-may-2026-html)
- [WPAS software renewal notice, December 2024](https://www.sell2wales.gov.wales/search/search_switch.aspx?ID=146593)
- Freedom of information: [Swansea Bay 20-J-035](https://sbuhb.nhs.wales/files/freedom-of-information-disclosure-log-2020/october/20-j-035-wpas-audit-features/), [Swansea Bay 23-E-033](https://sbuhb.nhs.wales/files/freedom-of-information-disclosure-log-2023/may/23-e-033-clinical-systems/), [Powys, March 2025](https://pthb.nhs.wales/use-of-site/freedom-of-information/disclosure-log/foi-disclosure-log-2025/march/foi26025-attachment-1/), [Cardiff and Vale 24/313](https://cavuhb.nhs.wales/about-us/governance-and-assurance/freedom-of-information/disclosure-log/2024/months/may/foi-24-313-epr-and-mdi-solutions-final-response-pdf/) [S]

**Integration**

- [Hywel Dda's list of DHCW integration requests, April 2026](https://hduhb.nhs.wales/about-us/governance-arrangements/freedom-of-information/disclosure-log/disclosure-log-appendices/1-integration-requests-to-digital-health-and-care-wales-dhcw-pdf-116kb/)
- [Swansea Bay SIGNAL internal audit, July 2024](https://swanseabay.nhs.wales/about-us/our-health-board/our-board-business/health-board-committees/audit-committee-papers/audit-committee-july-2024/4-1-sbuhb-2324-17-signal-system-final-internal-audit-report-hb-issue-pdf/)
- [NWIS API catalogue](https://nwisbeta.github.io/apiguides/api-catalogue) (archived) and [NHS Wales developer portal](https://developer.nhs.wales/)
- [DHCW software engineering handbook: RESTful API standards](https://gigcymru.github.io/dhcw-software-engineering-handbook/restful-api-standards/essential-good-practice-checklist/)
- [FHIR package `fhir.r4.wales` 2.6.1](https://simplifier.net/packages/fhir.r4.wales/2.6.1) and the [Wales FHIR implementation guide](https://simplifier.net/guide/fhir-standards-wales-implementation-guide)
- [WHC/2023/018, FHIR as a foundational standard](https://www.gov.wales/introduction-hl7-fhir-foundational-standard-all-nhs-wales-bodies-whc2023018) [S]
- [Waiting lists in the NHS Wales App, DHCW](https://dhcw.nhs.wales/news/latest-news/people-in-wales-can-now-track-their-nhs-waiting-list-progress-on-the-app/) and [a GP practice's notice of what it does and does not do](https://montgomerymedicalpractice.nhs.wales/nhs-wales-app-1)
- [E-referrals at Hywel Dda](https://dhcw.nhs.wales/news/archived-news/e-referrals-help-hywel-dda-reach-cancer-care-target/) [S]

**Rules, returns and audit**

- [Guidelines for the management of referral to treatment waiting times, April 2025](https://www.gov.wales/sites/default/files/publications/2025-04/planned-care-waiting-times-guidance-april-2025.pdf)
- [DSCN 2025/07, RTT weekly patient target list](https://dhcw.nhs.wales/data/information-standards/data-standards/data-standards-files/20250220-dscn-2025-07-referral-to-treatment-weekly-ptl-patient-level-data-set-d0-11-pdf/)
- [DSCN 2026/05, planned care outpatient activity](https://dhcw.nhs.wales/data/information-standards/data-standards/data-standards-files/20260122-dscn-2026-05-planned-care-outpatient-activity-data-set-d0-25-pdf/)
- [DSCN 2024/11, planned care referrals](https://dhcw.nhs.wales/data/information-standards/data-standards/data-standards-files/data-standard-change-notices-docs/dscns-2024/20240222-dscn-2024-11-planned-care-referrals-dataset-d0-6-1-pdf/) and [WHC/2025/034](https://www.gov.wales/data-standards-notice-change-planned-care-referrals-whc2025034-html)
- [NHS Wales Data Dictionary: core reference data scope](https://www.datadictionary.wales.nhs.uk/WordDocuments/scope127.htm)
- Hywel Dda internal audits: [data quality, February 2025](https://hduhb.nhs.wales/about-us/governance-arrangements/board-committees/audit-and-risk-assurance-committee-arac/arac-11-february-2025/4-3-data-quality-limited-assurance/) and [emergency waiting-time validation, October 2025](https://hduhb.nhs.wales/about-us/governance-arrangements/board-committees/audit-and-risk-assurance-committee-arac/arac-14-october-2025/5-2-validation-of-ed-waiting-time-data-final-ia-report/)
