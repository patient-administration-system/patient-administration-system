# Lessons: the NHS Wales Secondary Care Activity Dashboard

Researched 2026-11-25 from Digital Health and Care Wales (DHCW): the [publication page](https://dhcw.nhs.wales/data/statistical-publications-data-products-and-open-data/hospital-data/secondary-care-activity-dashboard1/), **all 14 pages of the Power BI report** (opened in a browser, with the filter panes and the alternative chart views), the [seven Excel extracts](https://dhcw.nhs.wales/data/statistical-publications-data-products-and-open-data/hospital-data/secondary-care-activity-dashboard1/secondary-care-activity-extracts/) and the [dashboard user guidance](https://dhcw.nhs.wales/data/statistical-publications-data-products-and-open-data/dashboard-user-guidance-pdf/). Only the English report was viewed. The wider Welsh setting is in [`../wpas/index.md`](../wpas/index.md).

This is research and advice; it changes no requirement. The tasks (`DASH-1` onward) are **proposed** and are not in `tasks.md`.

Marks: **[P]** read in the source. **[V]** computed by me from the published extracts. **[C]** read in this repository's code, not run. **[I]** my inference.

## The short answer

1. **We can build the outpatient half of this now, and only part of the admissions half.** Appointments, attendance, cancellation and did-not-attend by month are all in our data. New or follow-up, specialty codes, provider, and elective or emergency are not.
2. **Build a fixed monthly publication, not an open query tool.** Compute a small agreed set of tables once a month, suppress small numbers on the server, check the whole set together, keep every release, and draw the pages and the downloads from that. This is what `governance/analytics-differencing.md` already recommends.
3. **Fix three of our own counts first** [C]: an appointment whose date has passed with no outcome is reported as "still to happen"; a patient who arrived is counted as seen; and the analytics feed publishes a true total that can give away a hidden cell.
4. **Copy DHCW's habits, not its tool.** Notes, caveats, glossary, filter summary, refresh date, table-or-chart and downloads are all right. Doing it as our own pages makes it keyboard-usable, bilingual, linkable and testable.
5. **Publish the formula beside every rate, and test it.** The dashboard's note on its did-not-attend percentage does not match its published numbers in any of the 799 cells I could check [V].

## What the dashboard is

Public, monthly, national. Page dates: period "April 2019 to September 2026", released 19 November 2026, next release 23 December 2026; data refreshed 16 November 2026 [P]. Two sources: the **Admitted Patient Care** and **Outpatient Attendance** data sets, submitted by health boards from their patient administration systems [P]. So a PAS is the origin of every number on it.

### The pages

| # | Page | Default view | Other views |
|---|---|---|---|
| 1 | Home | Contents, sources, contact, feedback, user guidance | |
| 2 | Notes and Definitions | Text | |
| 3 | Caveats | Text | |
| 4 | Glossary | Text | |
| 5 | Number of Hospital Admissions (All Wales) | Line with a table strip beneath | |
| 6 | Number of Hospital Admissions (by Provider) | Table: month by provider | Chart |
| 7 | Inpatient Admissions (All Wales) | Line with table strip | |
| 8 | Inpatient Admissions (by Provider) | Small-multiple lines, one per provider, same scale | Table |
| 9 | Day Case Admissions (All Wales) | Line with table strip | |
| 10 | Day Case Admissions (by Provider) | Table | Chart |
| 11 | Outpatient Planned Appointments (All Wales) | Table: planned, did-not-attend percentage | Stacked column; 100% column (attended, cancelled, did not attend, unknown) |
| 12 | Outpatient Planned Appointments (by Provider) | Table: both figures per provider | Small-multiple stacked columns |
| 13 | Outpatient Appointments Not Attended (All Wales) | Columns with table strip | |
| 14 | Outpatient Appointments Not Attended (by Provider) | Small-multiple columns | Table |

So: **five measures, each nationally and by provider**, plus three pages of explanation. Every data page has Apply filters (a pane), a **filter summary** in words, the **last refresh date**, a button to the matching national or provider page, a table or chart switch, home, feedback and a page bar.

### The filters

| Filter | Admissions | Outpatients | Values seen |
|---|---|---|---|
| Provider | yes | yes | Seven health boards, Velindre, and "South East Wales Region" |
| Age group | yes | yes | `<16`, `16-17`, `18-74`, `75+`, Invalid |
| Calendar year and month; financial year | yes | yes | 2019 on; April to March |
| Treatment specialty; category | yes | yes | Coded list ("110 - Trauma & Orthopaedics"); Medical, Psychiatry, Radiology, Surgical, Unknown |
| Admission category | yes | | Elective, Emergency, Maternity, N/A, Unknown |
| Patient classification | all admissions | | Inpatient, Day case, Regular day/night attendance, Women using delivery facilities only, Unknown |
| Assessment unit activity | yes | | Include (default), Exclude |
| Attendance category | | yes | New, Follow-Up, Pre-Op Assessment, Patient Init(iated), See on Symptom, Remote Monitoring, Unknown |
| Attend or did not attend | | planned only | Attended, Cancelled, Did Not Attend, Unknown |
| Consultation method | | yes | Face to Face, Virtual Appointment (Patient Contact), Virtual Review (Non-Patient Contact), Unknown |

There is nothing by deprivation, language, ethnicity or sex, nothing on waiting, and nothing below provider.

### The rules it states [P]

- A **hospital spell** is the unit for admissions: continuous care with one provider, from admission to discharge, transfer to another provider, or death. Month and specialty come from the spell's first episode.
- Outpatient "planned appointments" **include** those not attended and cancelled.
- Counts **under 8 are suppressed** ("<8").
- Recent months are revised more than old ones. Private patients and well babies are excluded.
- Cardiff and Vale does not separate cancellations from non-attendance, so its cancellations sit in its "Did Not Attend".
- Figures are not comparable with the older Welsh Government series, with the reasons given.

### What the numbers show [V]

| | March 2019 | June 2024 | June 2025 | June 2026 |
|---|---|---|---|---|
| Outpatient planned appointments | 344,221 | 401,551 | 428,513 | 437,333 |
| Attended | 262,380 | 307,245 | 330,958 | 330,417 |
| Did not attend | 20,108 | 23,515 | 23,036 | 23,342 |
| Published did-not-attend percentage | 7.1% | 7.1% | 6.5% | 6.6% |

In June 2026 about 19% of planned appointments were neither attended nor missed: cancelled, or outcome unknown. By health board that share ran from 19% to 26% in those that record it, and was 0% in Cardiff and Vale, which does not.

## Assessment

### Worth copying

1. **Explanation before numbers.** Definitions, caveats and a glossary are pages of the product, one click from every chart.
2. **The filter summary in words.** Anyone seeing a screenshot knows what was included.
3. **"Unknown" is shown as an outcome**, not dropped. It is a data-quality measure in plain sight.
4. **Refresh date on every page; next release announced.**
5. **Small multiples with one scale per page** for providers, rather than nine lines on one chart, and no league table.
6. **Suppression is visible** ("<8"), not a silent zero, and a row total is blanked when a cell in it is hidden.
7. **Differences from other publications are explained.**
8. **Downloads** for people who will not use the report.
9. **Alternative text and button descriptions** are written for charts and controls.

### What to do differently

| # | Observation | What we should do |
|---|---|---|
| A | **The rate's note and the numbers disagree.** The note says the percentage is "a proportion of all appointments that weren't cancelled by the provider". In all 799 provider-month and total cells where I had the parts, it is exactly `did not attend / (attended + did not attend)`: patient cancellations are left out too [V] | One definition per measure, in code, with its numerator and denominator printed beside it and a test that recomputes the published figure |
| B | **A known difference in recording enters the national rate.** Cardiff and Vale's cancellations inflate its 8.5% and the all-Wales figure. Leaving it out, June 2026 falls from 6.6% to 6.2% [V] | A provider that cannot supply a part is marked **not comparable** in the table and left out of the combined rate, with both figures shown |
| C | **Two definitions of the same words.** Day case is "admitted with the intention of not requiring an overnight stay" in the Notes and "discharged on the same day as admission" in the Glossary; inpatient likewise [P]. The Notes date a spell by when its first episode *ended*; the model's own field names say episode *start* [P] | One registry feeds the glossary, the notes, the API and the tests |
| D | **The period on the page is not every measure's period.** Admissions run to September 2026, outpatients to June 2026; both begin in March 2019, not April [V]. The outpatient data set changed on 1 July 2026 (DSCN 2026/05), which may be why [I] | Each measure states its own first and last month, and why one is behind |
| E | **Blank is ambiguous.** Powys day cases show a blank in April and May 2020 and "<8" in June [V]. Zero, not submitted and not applicable look the same | Four distinct marks: `0`, suppressed, not supplied, not applicable |
| F | **Charts open on 2019.** With about 90 months, the latest figure needs a long sideways scroll | Open on the last 24 months, with the whole series a choice |
| G | **Dates are American** (11/16/2026) and the document language is `en-US` | Locale dates from the catalogue, in both languages |
| H | **Hard to use without sight or a mouse.** On the pages with a chart and table strip, the page text I could read held no figures at all; on the table pages it held only the visible rows | HTML tables, always present, with the chart beside them |
| I | **No address for a view.** Filters live in the session, so a filtered view cannot be linked or cited | Filters in the URL |
| J | **Links that do not work for the public:** definitions point to an internal network address, and one goes through a mail-scanning redirect | The link checker runs over the published pages |
| K | **Extracts lack a data dictionary.** Column headings are model names (`DidNotAttendNumerator_Suppressed`); Excel only; they cannot be joined without care | CSV and JSON, tidy (one fact per row), with a metadata file and a schema |
| L | **No release history.** Revised figures replace old ones | Every release kept; what changed is a table |
| M | **Counts only.** No events, no size of population, no distribution | Annotate known events; give rates only with their base |

### Suppression: the lesson to take most seriously

A dashboard is not one table. The same cell can be reached through the national page, the provider page, a filter, a download, and a rate printed beside its denominator. Blanking a total in one view does not protect a cell if another view still gives the total, and hiding a count does not protect it if its rate and base are shown. And when the raw numbers travel to the browser or the report engine and are hidden by a display rule, the display rule is the only protection.

So for us: **suppress before the data leave the server, treat a release as one linked set, withhold a rate whenever its count or its complement is withheld, and test by attack.** I did not try to recover hidden figures from DHCW's report engine. Anything specific belongs in a message to DHCW, not on this page.

## Where we are [C]

### What we hold against what the dashboard needs

| Dashboard item | Here | State |
|---|---|---|
| Appointment by month | `start_datetime`, in the clinic's time zone | Ready |
| Attended | `fulfilled` (and `arrived`, see below) | Ready after a fix |
| Did not attend | `no_show` | Ready |
| Cancelled | `cancelled`, with who and how much notice | Better than the source |
| Unknown | No outcome after the date | Derivable; mislabelled today |
| Consultation method | `modality`: in person, video, phone | Ready; a review without the patient is not an appointment here |
| Age group | `person_demographics.age_band`, eight bands | Bands differ; a mapping is **not** possible for 16 to 17 |
| New, follow-up, PIFU, see on symptom, pre-op | Not on the appointment; PIFU has its own episodes | Missing |
| Treatment specialty and category | `schedules.service_type`, free text | Missing as codes (WPAS-18) |
| Provider, site | Facilities have a code; a schedule's owner is a person, bed, room or piece of equipment | Not reachable from most appointments |
| Admissions | `admissions.admitted_at`, encounter `class` | Count ready; a spell is not modelled |
| Inpatient, day case | `EncounterClass` | Ready as recorded; not "intended" against "actual" |
| Elective, emergency, maternity | Not held | Missing |
| Regular day or night attendance | Not held | Missing |
| Assessment unit | Not held | Missing |
| **Not in the dashboard, ours already:** deprivation, language, time of day, notice given, refill rate, waits, follow-up past target, list-validation removals, PIFU uptake | `analytics/`, `reports/` | Ready |

CAS-6 records that a dashboard page was never built, and I found no call to `/api/reports` or `/api/analytics` in the UI's API client.

### Three faults in our own figures

| # | Finding | Where | Effect |
|---|---|---|---|
| G1 | `booked` is described as "still to happen" but counts `booked` and `proposed` with no test of the date | `reports/mod.rs` `activity_rows` | In a past month, every unrecorded outcome looks like a future appointment. DHCW would show it as Unknown |
| G2 | `attended` counts `arrived` as well as `fulfilled` | same | Someone who arrived and was not seen counts as seen. (DHCW counts "arrived late and could not be seen" as *did not attend*; from July 2026 its code `01` requires "was seen".) |
| G3 | `suppress` hides one extra cell when exactly one is hidden, but the **true total is always published**. With a single cell under k there is nothing else to hide, so the total **is** the hidden count. With several dimensions, cells are treated as one flat list, so a row's or column's own total is not protected | `analytics/dims.rs` `suppress`, `analytics/reports.rs` `outcomes` | A narrow window gives away a small number. FR-90 requires the total, so the requirement needs changing with the code. The refill report has the same shape, and judges a cell by its base alone: 1 refilled of 12 is shown |

G3 is a privacy fault in what exists today, whatever is decided about dashboards. **Fixed 2026-12-18 (SEC-12, FR-90)** for totals and margins; the refill rate with a small numerator is still shown. G1 and G2 stand.

## Advice: how to build it

### Shape

```mermaid
flowchart LR
    A[Appointments, encounters, admissions] -->|monthly job, clinic time| B[Build in memory:<br/>all tables of one release]
    R[Measure registry:<br/>names, formula, notes, languages] --> B
    B --> S[Suppress the whole set<br/>then attack test]
    S -->|passes| P[(Release: suppressed cells only)]
    S -->|fails| W[Work item for a named person]
    P --> H[A person approves]
    H --> API[Read-only API]
    API --> UI[Pages: tables and charts]
    API --> D[CSV, JSON, metadata]
```

### Decisions I recommend

1. **Two products, kept apart.** *Operational* (signed-in staff, live, their own service, unsuppressed, audited) and *published* (fixed, monthly, suppressed, approved). Mixing them is how small numbers leak. This page is about the second; the first is `clinic-activity` made correct and given a page.
2. **A measure registry in the domain crate.** Each measure has a code, unit, numerator, denominator, inclusions, exclusions, source fields, first month, and text in every locale. Notes, glossary, API, charts and tests all read it. National shapes are **profiles** (NFR-26): `wales-scad` gives DHCW's bands, specialties, financial year and threshold; a generic profile is the default.
3. **Store only releases, and only suppressed cells.** Tables `publication_releases` (id, profile, built, approved by, period, state, replaces) and `publication_cells` (release, table, month, dimension codes, measure, value or state). State is one of `value`, `zero`, `suppressed`, `not_supplied`, `not_applicable`, `not_comparable`. Unsuppressed working figures are never written.
4. **A short list of tables, fixed in advance.** Start with eight (below). A new table is a reviewed change, because it changes what the set reveals.
5. **Threshold:** our default of 10 stays; a profile may set 8 to match DHCW, never below 5 (FR-89).
6. **A named person approves each release**, and it can be withdrawn. Approval is not by the person who built it (TSC-9).
7. **Our own pages and SVG, not Power BI.** Lily for Svelte already has `LineChart`, `ColumnChart` and fifteen other chart containers: each takes our inline SVG and a **data table as a sibling**, which is exactly the accessible pattern. They draw nothing, so we write one small SVG renderer. The CSP forbids inline styles: use SVG attributes and classes. Server-rendered, so it works without JavaScript.
8. **Support only (NFR-11).** No ranking of providers or clinics, no clinician-level figure, no red and green on people, no score. A did-not-attend rate is shown with what the service did about it: reminders delivered, offers made, slots refilled.

### The first release

| Table | Rows and columns | Measures |
|---|---|---|
| T1 | Month | Planned, attended, cancelled by patient, cancelled by provider, did not attend, outcome not recorded |
| T2 | Month by service | As T1 |
| T3 | Month by consultation method | As T1 |
| T4 | Month by age band | Planned, attended, did not attend |
| T5 | Quarter by deprivation quintile | Planned, attended, did not attend |
| T6 | Quarter by language | Planned, attended, did not attend |
| T7 | Month by notice class | Cancellations; released slots refilled |
| T8 | Month by encounter class | Admissions |

T5 and T6 are quarterly because the cells are smaller. T1 to T4 and T8 answer the DHCW pages; T5 to T7 are what DHCW does not show.

**Three rates, each named by its formula**, never a bare "DNA rate":

- *Missed, of those expected on the day:* `did not attend / (attended + did not attend)`. Matches DHCW's published figure.
- *Missed, of those the service kept:* `did not attend / (planned - cancelled by provider)`. What DHCW's note describes.
- *Outcome not recorded:* `unknown / planned`. Data quality, shown first, because the other two mean little when it is high.

Every row must add up: planned is the sum of its five outcomes (FR-109 already requires this of the operational report).

### The pages

| Page | Contents |
|---|---|
| `/statistics` | What this is, period per measure, last and next release, downloads, contact |
| `/statistics/notes`, `/caveats`, `/glossary` | Generated from the registry |
| `/statistics/appointments` | T1 to T3: headline sentence, chart, table |
| `/statistics/missed` | T1, T4 to T6, with the formula above the chart |
| `/statistics/changes` | T7: cancellations, notice, refill |
| `/statistics/admissions` | T8 |
| `/statistics/releases` | Every release, what was revised and by how much |

On each data page: filters as a form in the URL; the filter summary in a sentence; last 24 months by default; chart then table, both always in the page; a four-mark key for empty cells; annotations for known events; download of exactly what is shown. UK statistics guidance agrees on the essentials: titles, sources and footnotes in the page text, SVG, a text alternative directly after the chart, horizontal labels, no more than ten light gridlines, thousands separators [P, Analysis Function checklist]. The regulator's guidance adds pre-announced release dates, equal access and explained revisions, and asks first **whether a dashboard is needed at all** [P, OSR]. Two people should name the decision each page helps them make before it is built.

Whether a health board's figures from this PAS are *official statistics* is the board's decision. Until then label them **management information**.

### The attack test

The acceptance test for a release, run on seeded and hostile data:

1. Write every published number as an equation over the true cells: cells, row and column totals, grand totals, rates with their bases, and the previous release.
2. For each withheld cell, find the smallest and largest value consistent with all of them (a small linear programme; or, for tables this size, interval propagation).
3. **Fail** if any range is a single value, or narrower than a set width.
4. Fail if a withheld cell has a published rate, share or base that fixes it.
5. Keep hostile cases as fixtures: one non-empty cell, two hidden cells whose total is 2, a provider with one month, a revised release that changes one cell.

This also tests G3's fix, and the feed itself.

## Proposed tasks

| Proposed | Size | What | Acceptance | Needs |
|---|---|---|---|---|
| **DASH-1** | S | **Fix G3.** No total that gives away a hidden cell; rows and columns protected, not only the grand total; FR-90 reworded | One cell under k shows neither the cell nor the total; a two-way table's margins do not give a hidden cell; hostile fixtures pass; refill report included | Nobody |
| **DASH-2** | S | **Fix G1 and G2.** `outcome not recorded` for a past appointment still booked, proposed or only arrived; `attended` is `fulfilled` | A past month has no "still to happen"; rows still add up; the OpenAPI change noted | A service owner to agree what "arrived" means |
| **DASH-3** | S | **A work item for outcomes not recorded** after n working days (TSC-1, TSC-3) | One item per clinic session, closed when the outcomes are in | Nobody |
| **DASH-4** | M | **Measure registry** with formulas and text in every locale | Notes and glossary generated; a test recomputes each published rate from its own numerator and denominator | Welsh review of the text |
| **DASH-5** | M | **Dimensions:** month, financial year, consultation method in the feed; facility reachable from a schedule | T1 to T4 build from seed data | Nobody |
| **DASH-6** | L | **Publication:** build job, release tables, suppression over the set, approval, withdrawal, retention | A release is the same when built twice from the same data; nothing unsuppressed is stored; only an approved release is readable | An information governance lead for threshold and terms |
| **DASH-7** | M | **Attack test** as above, in CI | Fails on each hostile fixture without suppression, passes with it | Nobody |
| **DASH-8** | M | **Read-only API and downloads:** CSV, JSON, metadata, schema; cacheable, no person-level parameter | Golden files; formula-injection guard kept | Nobody |
| **DASH-9** | L | **Pages and charts** on Lily containers and our SVG | axe clean on every route and locale; the table holds every figure in the chart; works without JavaScript; 320 pixels wide; a URL reproduces a view | Welsh review |
| **DASH-10** | M | **`wales-scad` profile:** DHCW's age groups, attendance categories, specialties and categories, financial year, threshold 8 | Our output for a synthetic month has the same columns as the extracts | WPAS-17 and WPAS-18; a separate age grouping from the date of birth |
| **DASH-11** | M | **Admissions properly:** admission category, patient classification, spell | A transfer inside a provider does not make a second spell | A records manager's rules |
| **DASH-12** | S | **Operational activity page** for signed-in staff over `clinic-activity` | Role-limited, audited; never linked from the published pages | Nobody |
| **DASH-13** | S | **Reconcile with the return:** published T1 against the outpatient extract (WPAS-19) | Every difference listed with a reason | WPAS-19 |

**Order.** DASH-1 now, on its own: it is a privacy fix. Then DASH-2, 3 and 12, which make today's figures honest and visible. Then DASH-4, 5 and 7 before 6, so that nothing is published until the test that could stop it exists. Then 8 and 9. DASH-10, 11 and 13 with a Welsh board.

**Not proposed:** embedding Power BI (a third-party service in a patient system's pages, and the faults at H and I); provider rankings; clinician-level pages; a free-form public query builder; prediction; copying DHCW's or NHS Wales's logo, colours or name, because our pages must not look like theirs.

## What would make ours better than the original

Only where our data allow it, and only after the basics are right: **why** (barrier codes, with small numbers withheld); **what was done** (reminders, replies, offers); **who is missed** (deprivation and language, with a base); **notice** (an early release is not a miss); **what changed between releases**; a reader can **link to a view**; and every figure has a **test**.

## Questions to ask

1. DHCW: which is right, the note on the did-not-attend percentage or the figures?
2. DHCW: will Cardiff and Vale's cancellations be separated once DSCN 2026/05 data arrive, and is that why outpatients stop at June?
3. DHCW: "South East Wales Region" appears as a provider from August 2025. Is a regional centre's activity excluded from its boards' own columns?
4. DHCW: may the extracts' layout be relied on, and under what licence?
5. A board: who reads the dashboard, and what did they last decide from it?
6. An information governance lead: 5, 8 or 10, and who approves a release?
7. A clinic manager: at what point is "arrived" "seen"?

## Limits of this research

- The report was read as a visitor. The report definition and field list that every visitor's browser receives were looked at to list pages, filters and measure names; no query was written against the data behind it.
- Percentages marked [V] come from the extracts as downloaded on 2026-11-25; they will be revised. The identity in A was checked on 799 cells from March 2019 to June 2026, to six decimal places.
- Not viewed: the Welsh report, every specialty in the filter list, and every combination of filters. I tested neither keyboard nor screen reader use: H is from the page text and accessibility labels, and may understate what assistive technology can reach.
- G1 to G3 are from reading code. No test was run.
- DHCW's other dashboards (beds, waiting lists, cancer) were not studied, and no small-numbers standard was read in full.

## Sources

- DHCW: [Secondary Care Activity Dashboard](https://dhcw.nhs.wales/data/statistical-publications-data-products-and-open-data/hospital-data/secondary-care-activity-dashboard1/), [extracts](https://dhcw.nhs.wales/data/statistical-publications-data-products-and-open-data/hospital-data/secondary-care-activity-dashboard1/secondary-care-activity-extracts/), [user guidance, September 2025](https://dhcw.nhs.wales/data/statistical-publications-data-products-and-open-data/dashboard-user-guidance-pdf/)
- [DSCN 2026/05, planned care outpatient activity](https://dhcw.nhs.wales/data/information-standards/data-standards/data-standards-files/20260122-dscn-2026-05-planned-care-outpatient-activity-data-set-d0-25-pdf/)
- [Office for Statistics Regulation, guidance on dashboards](https://osr.statisticsauthority.gov.uk/guidance/regulatory-guidance-dashboards/)
- [Government Analysis Function, accessible charts checklist](https://analysisfunction.civilservice.gov.uk/policy-store/charts-a-checklist/)
- This repository: [`governance/analytics-differencing.md`](../../../governance/analytics-differencing.md), `src/reports/`, `src/analytics/`
