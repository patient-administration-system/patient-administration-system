# 5. Domain model

Authoritative field-level detail is in the server's [`spec.md`](../patient-administration-system-with-rust/spec.md) and `src/models/`. This chapter fixes the vocabulary and the rules other chapters rely on.

```mermaid
erDiagram
    FACILITY ||--o{ WARD : has
    WARD ||--o{ ROOM : has
    ROOM ||--o{ BED : has
    ENCOUNTER ||--o| ADMISSION : "may become"
    ADMISSION ||--o| DISCHARGE : ends
    SCHEDULE ||--o{ SLOT : offers
    SLOT ||--o| APPOINTMENT : "booked as"
    APPOINTMENT_SERIES ||--o{ APPOINTMENT : generates
    WAITLIST_ENTRY }o--|| RTT_PATHWAY : "clock"
    LETTER_TEMPLATE ||--o{ GENERATED_LETTER : renders
    APPOINTMENT ||--o{ GENERATED_LETTER : "reminded by"
```

People are not modelled here. Rows carry `person_id` (patient) and `worker_id` (staff) from the upstream services.

## Names of people

It is common in some regions for people to have a first given name, a middle name or names, and a last family name, and then to go by their middle name for most purposes. In others a person has one name, or no family name, or the family name first. So a name is never assumed to be a first name and a last name, and what a person is called is never assumed to be their first name (NFR-26, FR-283).

The PAS reads a name from the upstream person record, and reads it one way everywhere (`communication::names` in the domain crate):

| Part | Where it is in the record | Example |
|---|---|---|
| First given name | The first of `given` | Jane |
| Middle names | Every later one of `given`, in order | Marie Anne |
| Family name | `family` | Doe |
| Whole name | `text`, else the parts joined | Jane Marie Anne Doe |
| Name they go by | The given name of another name marked `usual`, in `name` or `additional_names` | Marie |

The name a person is recorded under is the one marked `official`, else the first that is current. A name marked `old`, or outside its `period`, is not theirs any more. A former, maiden or nickname is never what a message or a page calls them.

A message greets a person by the name they go by. Staff see the whole name and the name they go by. An address label and another system get the whole name.

## Time zones

An organisation may be in multiple time zones: global companies, worldwide nonprofits, multinational agencies and nomad workers are examples. So may clinicians and patients, including a clinician and a patient in the same appointment: travel medicine, tourism health care and cross-border treatments are examples (NFR-40). A time zone is therefore not a property of the organisation or the deployment. Today it is (`PAS_TIMEZONE`); which of a place of care, a clinician, a staff member and a patient carries a zone, and which one governs each date and time, is not yet decided (TZ-1).

Where no zone is set for a time, entry of that time is blocked; no zone is guessed or defaulted. A zone name that is not recognised is an error, not an unset zone (NFR-41). Today that is the deployment's one zone. Every time entry offers "Now", saved as UTC; it needs no zone (NFR-42). A recurring session's time of day is the exception so far.

## Appointment status

`proposed → booked → arrived → fulfilled`, with `cancelled` and `no_show` as terminal states. A transition to the same state, or out of a terminal state, MUST be rejected.

## Planned encounters (PCC-8)

The Care Coordination guide (a draft proof of concept) says future activity is an `Appointment` and a registration never holds a `planned` encounter. We keep one narrow exception: **`pre_admit` creates an inpatient encounter in `Planned`** (HL7 v2 `ADT^A05`, undone by `ADT^A38`, `cancel_pre_admit`). Decided 2026-11-02, by me from the code, not yet by a records owner.

- **Why it stays.** A pre-admission is not a booked slot: it has no schedule and no slot, it holds a bed (`Reserved`), and it has its own message pair. An `Appointment` would have to invent a slot to carry it. `Planned → Arrived` and `Planned → Cancelled` are the states `admit` and `cancel_pre_admit` already use.
- **What is not allowed.** Nothing else creates a `Planned` encounter: an outpatient or clinic visit that is in the future is an `Appointment` and only becomes an encounter when the patient arrives. A new feature that books a future visit MUST use an `Appointment`.
- **Cost.** Anything that counts encounters must count by status, or it counts pre-admissions that never happened. I have not checked the reports for this.
- **Open.** The guide's reason for the rule was not read, only its statement of it (`spec/compare/patient-care-coordination/`). OFH-4 (a hold with an expiry on the bed) would also settle what happens to a `Planned` encounter whose reservation lapses.

## Bed reservations (OFH-4)

A pre-admission (`ADT^A05`) reserves a bed (`Available → Reserved`) and opens a `Planned` inpatient encounter. Since OFH-4 it also records a **reservation**: the bed, the person, the planned encounter, who made it, when, and an optional `expires_at`.

| Reservation | Meaning |
|---|---|
| open (`released_at` empty) | The bed is held. At most one open reservation per bed. |
| `released`, reason `cancelled` | `cancel-pre-admit` (`ADT^A38`) closed it; bed `Available`, encounter `Cancelled`. |
| `released`, reason `expired` | `expires_at` passed; a job gave the bed back and cancelled the planned encounter. |

`expires_at` is set from the request's `hold_minutes`, else `PAS_BED_HOLD_MINUTES`; with neither the hold never lapses, as before. Every change is a row in `bed_occupancy_events` (`reserved`, `cancelled`, `expired`, with the person and the actor). **Not covered:** `admit` still accepts only an `Available` bed, so a reservation is never closed by the admission it was for; the occupancy log holds reservations only, not admissions, transfers or discharges (those are in `bed_assignments`).

## Referral status (PCC-2)

A referral has six states. `received` is where every referral starts; `closed`, `returned_with_advice` and `redirected` are final. The code holds the table as `referrals::is_legal_move`, and the database test `every_move_of_the_lifecycle_table_is_allowed_or_refused_as_written` tries every from-state against every move through the real operations.

| From | Legal moves (operation) | Refused |
|---|---|---|
| `received` | `waitlisted` (waitlist), `booked` (book), `closed` (close), `returned_with_advice` or `redirected` (triage) | back to `received` |
| `waitlisted` | `booked` (book), `closed` (close) | waitlisted again, triage, back to `received` |
| `booked` | `closed` (close); back to `waitlisted` or `received` when its appointment is cancelled or missed | booked again, waitlisted by request, triage |
| `closed`, `returned_with_advice`, `redirected` | none | every move |

Rules behind the table:

- Triage happens once and only on a referral just received (NEW-11); a redirect creates the replacement referral in the same transaction, so the patient is never left without one.
- A booked referral can still be closed. That is the one move out of `booked` that anybody asks for.
- When its appointment is cancelled or missed and it has no other, the server puts a booked referral back: to `waitlisted` when it has a waiting-list entry (which is waiting again too), else to `received` (FR-108, FND-21). `is_legal_move` holds the moves that are asked for, so it does not list this one. Referrals whose appointment was cancelled before this rule stay `booked`, and waiting-list entries left waiting by an earlier booking are not closed.
- **The guide's edge rules we do not have** (a decline after acceptance, a cancel request that loses to an outcome that arrived first, a no-show that rebooks or ends the referral, a deferred referral that resumes). They need states we do not hold. Whether a service wants them is PCC-3, and it is asked of a referral-handling service, not decided from a draft guide.

The guide (PatientCareCoordination, a draft proof of concept) has twelve states: `requested`, `accepted`, `declined`, `information_requested`, `redirected`, `deferred`, `appointment_booked`, `no_show`, `interim_report`, `cancel_requested`, `cancelled`, `completed`. Mapping, as I read it and not checked against IHE 360X:

| Guide state | Here |
|---|---|
| `requested` | `received` |
| `appointment_booked` | `booked` (and `waitlisted` before it, which the guide has no state for) |
| `redirected` | `redirected` |
| `completed`, `cancelled` | `closed` (one state; the reason is in the audit log) |
| `declined`, `information_requested` | nearest is `returned_with_advice` |
| `accepted`, `deferred`, `no_show`, `interim_report`, `cancel_requested` | none |

We receive and triage referrals; we do not tell the sender (PCC-4).

## Suspected conditions (WPAS-1, WPAS-8, spec 20)

A referral may carry suspected conditions. Each has a condition code from the active profile (WPAS-8: `cancer`, `obstructive_sleep_apnoea`, `diabetes`, `cardiovascular_disease`, `parkinsons_disease`, `dementia` in the built-in ones), an optional subtype with the scheme of its list, a point of suspicion (a date), the named clinician who suspected it, the member of staff who recorded it, an optional Unique Pathway Identifier, and the rules it was recorded under: the profile, the target in days, whether a patient's cancel is held, and the booking priority. It is `open` until its clock stops, once, for one reason: `treatment_started`, `downgraded`, `died`, `withdrawn` or `entered_in_error`, with the stop date and who recorded it. A stopped suspicion is final. Its wait is whole days from the point of suspicion to the stop date (or today), with no pauses.

## Delivery channels

`print` (postal letter), `email`, `sms`, `whatsapp`, `apple_messages`, `portal`. A template lists its channels in preference order.

| Channel | Recipient | Delivered when |
|---|---|---|
| `print` | none | an operator marks the letter sent |
| `email` | patient's email | the email sender accepts it |
| `sms`, `whatsapp` | patient's phone | the sender accepts it |
| `apple_messages` | phone, else email | the sender accepts it |
| `portal` | none (the patient signs in) | the moment it is stored |

A letter has status `pending`, `sent` or `failed`. A `sent` or `pending` letter for an appointment and template means that appointment has been reminded.

## Template variables

`patient` (the upstream person), `appointment` (`id`, `start`, `end`, `reason`) for reminders, and `portal_url` when `PAS_PORTAL_URL` is set.
