# Patient Administration System FAQ

**If you need help with a real appointment, contact the clinic using the details on your appointment letter.** This project develops hospital administration software. It has no public patient sign-in and is not in use with real patients. The answers below describe what the software does today. [Project status](../../README.md) · [Scope](../../spec/02-scope.md) · [Machine-readable FAQ (Schema.org JSON-LD)](schema.jsonld)

- [Finding an appointment](#finding-an-appointment)
- [Changing an appointment](#changing-an-appointment)
- [Waiting lists and earlier appointments](#waiting-lists-and-earlier-appointments)
- [Messages and help attending](#messages-and-help-attending)
- [For hospital staff and organisations](#for-hospital-staff-and-organisations)
- [How the questions were chosen](#how-the-questions-were-chosen)

## Finding an appointment

### Where can I see my appointment? What if I have a letter but the screen is empty?

In the web portal, sign in and open **My appointments**. **As a list** shows the date, time, reason and booking status together. Hospital messages are under **My messages**. If an expected visit is missing, keep the letter and ask the booking team to check it before changing your plans. An empty list does not establish that a visit was cancelled. [Appointment screen](../../patient-administration-system-ui-with-svelte/src/routes/my/appointments/+page.svelte) · [Message screen](../../patient-administration-system-ui-with-svelte/src/routes/my/messages/+page.svelte)

### Why can I sign in but still get an access error?

Ask the clinic to check that your account is linked to the right patient record and that staff have recorded the identity check. The portal checks both before showing personal information. If you ever see another person's appointment, sign out and tell the clinic so it can investigate the link. [Patient access checks](../../patient-administration-system-ui-with-svelte/src/lib/server/guard.ts)

### Why does my reminder show a different time from the appointment list?

They should match. The web appointment list, the reply link and the short-notice offer all show the clinic's local time, and the appointment page names the clock it uses. If a reminder and the list disagree, ask the clinic to confirm when to attend. [Web date and time rules](../../spec/locales.md) · [Reply screen](../../patient-administration-system-ui-with-svelte/src/routes/r/%5Btoken%5D/+page.svelte) · [Offer screen](../../patient-administration-system-ui-with-svelte/src/routes/o/%5Btoken%5D/+page.svelte)

### Can I book a first appointment, see test results or order a prescription here?

Contact the hospital booking team about a first appointment. The patient portal lets you view hospital bookings, and a reply link can offer another time for an existing booking. For test results, medicines or a GP appointment, use the service that provides that care. [Project scope](../../spec/02-scope.md) · [Patient and staff roles](../../spec/03-stakeholders-and-users.md)

### Can I manage appointments for my child or someone I care for?

Ask the clinic how it checks and records permission for you to act on someone's behalf. The PAS can record which actions a carer is allowed to take, when permission ends and whether it has been withdrawn. The patient portal currently shows only the signed-in patient's own record. A separate carer sign-in is still outstanding. [Carer access work, NEW-7](../../tasks.md) · [Patient access rules](../../spec/03-stakeholders-and-users.md)

### Can I see my real appointments in the iPhone or Android app?

The iPhone, iPad and Android apps show example appointments only. You can try the appointment list in 21 languages, including English and Welsh. For an actual booking, use the contact details or service your hospital gave you. [Mobile app features and limits](../../spec/mobile-apps/index.md)

## Changing an appointment

### I opened a reminder link by accident. Did I confirm or cancel?

Opening the link leaves your booking as it was. Choose **Confirm that I am coming** to confirm. To cancel, choose **Cancel my appointment** and then **Yes, cancel my appointment**. Giving a reason is optional. If you only want to speak to someone, **I need help** directs you to the number on your letter and leaves the link usable. [Reply-link rules, FR-57 and FR-126](../../spec/06-functional-requirements.md)

### Can I look for a better time without losing the one I have?

Yes. Choose **I need a different time** on the reply link. You keep your booking while you look. Choosing an available time moves the booking and shows the new time. If someone takes it first, your original booking stays in place and you can ask again. If the page says staff will contact you, keep your original appointment until a change is confirmed. [Rebooking rules, FR-62 to FR-65](../../spec/06-functional-requirements.md)

### I asked to cancel. Why does the page say someone will phone me?

For certain urgent appointments the clinic keeps the slot and asks a member of staff to call you before releasing it. If you see that message, your appointment is still booked. Contact the clinic directly if the appointment is close and you cannot attend. [Cancellation and follow-up, FR-58](../../spec/06-functional-requirements.md)

### What if my link has expired or says it has already been used?

Call the clinic using the number on your letter and ask staff to check the current booking. An expired or used link cannot make another change. The message alone does not tell you whether the appointment is booked, moved or cancelled. [Reply-link rules, FR-57](../../spec/06-functional-requirements.md)

## Waiting lists and earlier appointments

### Can I see my place in the queue or find out when I will be seen?

Ask the booking team about your referral. Staff can see which service holds it, whether you are waiting or booked, and how long the pathway has been open. The current patient portal shows appointments and messages. It gives no personal queue position or predicted appointment date. [Patient enquiry, FR-217](../../spec/06-functional-requirements.md) · [Patient and staff roles](../../spec/03-stakeholders-and-users.md)

### If I miss or cancel my appointment, do I lose my place on the waiting list?

If the appointment is linked to a waiting-list entry, the PAS returns that entry to **waiting** when the appointment is missed or cancelled. Contact the booking team about a new time. If you successfully move your appointment using a reply link, the entry follows the new booking. [Waiting-list rules, FR-24 to FR-26](../../spec/06-functional-requirements.md)

### Why am I being asked whether I still need an appointment?

Staff can check with people who have waited a long time. If you still need the appointment or are unsure, tell the team. Either answer keeps you on the list during that check. Silence alone cannot remove you. Staff must send a follow-up letter, allow time for a reply and record a decision. If you were removed through this process in error, contact the team promptly. They can reinstate the entry within 90 days and count the time you were away. [Waiting-list checks, FR-171 to FR-174](../../spec/06-functional-requirements.md)

### How does a short-notice offer work? What if I cannot take it?

Tell the booking team if you can come at short notice. When standby offers are enabled, the PAS offers a suitable freed slot to one person at a time, starting with the person who has waited longest on standby. Opening the link lets you see the time. **Yes, I will take it** books the slot if it is still available. **No, thank you** or letting the offer expire allows the team to offer that slot to someone else. [Standby and offer rules, FR-30 and FR-96 to FR-100](../../spec/06-functional-requirements.md)

### Could a missed appointment or a need for extra help reduce what I am offered?

The same booking options and standby order apply with or without a support flag. If a clinic enables the optional attendance score, it can use it to offer extra help, such as a phone call. The rules forbid withholding a slot, moving someone down the list, overbooking or delaying contact because of a score. [Support-only rule, NFR-11](../../spec/07-non-functional-requirements.md) · [Booking checks, FR-79 and FR-135](../../spec/06-functional-requirements.md)

## Messages and help attending

### Can I stop text reminders or ask for letters instead?

Where two-way texting is connected, replying **STOP** opts that number out of text-style messages. **START** lifts that opt-out. Email is separate. Ask staff to record a letter-only preference if you need all correspondence on paper. The project supports portal messages and preparing letters. Live carrier connections and posting letters require local arrangements. [Consent and letter-only rules, FR-49 to FR-51 and FR-113](../../spec/06-functional-requirements.md) · [Messaging work, NOT-1 to NOT-4](../../tasks.md)

### My family shares a phone. What if a reminder is for someone else?

Leave the appointment link unused and contact the clinic through a number you already know. Ask staff to check the recorded contact details. If a text reply comes from a number shared by several patient records, the PAS sends it for staff review without changing a booking. A **STOP** reply still applies to the number, so it can affect reminders for others who share it. [Shared-number and opt-out rules, FR-47 and FR-49](../../spec/06-functional-requirements.md)

### How do I ask for an interpreter, large print or step-free access?

Tell the booking team what you need when arranging the visit. Staff can record adjustments such as large print or step-free access. If an interpreting need is recorded before booking, the PAS creates a request for that appointment. Ask staff whether the interpreter is confirmed, especially if your appointment is soon. [Interpreter and adjustment rules, FR-182 and FR-184](../../spec/06-functional-requirements.md)

### Can I read the portal in Welsh or another language?

Use the language menu. The web portal includes 52 locales across 25 languages, including English, Welsh, and right-to-left Arabic and Urdu. Changing the menu language changes the interface. Letters and reminders use the wording prepared for that message. The project records the non-English translations as drafts awaiting fluent review. [Web languages and review status](../../spec/locales.md)

### If I confirm my appointment, is transport booked too?

Ask the booking team to confirm your ride separately. The PAS can request transport after you confirm the appointment if staff have recorded your eligibility and you have agreed to share your pick-up address. A failed request leaves your appointment confirmed and alerts staff to call. Moving a visit cancels the old ride, and the new appointment needs its own confirmation. Live transport depends on a provider arrangement. [Transport rules, FR-84 to FR-87](../../spec/06-functional-requirements.md) · [Transport provider work, CAP-15](../../tasks.md)

### Can I attend by phone or video? What if the video fails?

Ask your clinic whether your booked visit is suitable. For an approved service, staff can arrange a change that keeps the same time and clinician. A clinician reviews the change and can return it to an in-person visit. If the video fails, contact the clinic. Once staff record the failure, the PAS changes the visit to phone and creates a task for someone to ring you. [Virtual visits, FR-66 to FR-69 and FR-150](../../spec/06-functional-requirements.md)

## For hospital staff and organisations

### A patient is on the phone. Where can I check their referral and find out who changed the booking?

Use **Patient enquiry** with the patient identifier to see referrals, waiting-list entries, appointments, admissions and letters together. Use **History** with the appointment identifier to trace a booking change, or with the patient identifier to see contact history. For a cancellation, the record includes the actor, time and reason code. [Patient enquiry, FR-217, and cancellation history, FR-74](../../spec/06-functional-requirements.md) · [History screen](../../patient-administration-system-ui-with-svelte/src/routes/history/+page.svelte)

### Where can I see which beds are occupied on a ward?

Open **Ward overview** and select the ward. For each occupied bed you can see the patient identifier, when the patient moved into that bed and how many days they have been in hospital. For an expected discharge date or a clinical handover, consult the team responsible for the patient's care. [Ward overview, FR-218](../../spec/06-functional-requirements.md)

### Why is a figure missing from the appointment outcome report? Does it mean zero?

A withheld figure means the report is protecting a small group. The default threshold is ten. The report can also hide another group so that subtracting the visible figures from the total cannot reveal the first one. Treat withheld values as unknown when interpreting the report. [Outcome reporting rules, FR-88 to FR-91](../../spec/06-functional-requirements.md) · [Privacy limits of the reports](../../governance/analytics-differencing.md)

### Can our hospital use this outside Wales or connect it to an existing system?

The PAS supports local profiles over a shared core. For example, an organisation can configure which suspected conditions it tracks and the waiting-time targets it uses. Integration options include REST, FHIR R5 and HL7 v2. Check the documented operations and limitations against the exchange you need. Before use with real patients, the deploying organisation still needs safety and privacy sign-off, tested local integrations and patient and staff usability testing. [Worldwide design](../../spec/01-purpose-and-vision.md) · [Profiles](../../spec/20-suspected-conditions.md) · [API coverage](../../spec/09-api-surface.md) · [Path to production](../../governance/path-to-production.md)

## How the questions were chosen

These questions draw on the project's requirements, patient and staff screens, and the published guides below. They are anticipated questions. The project has yet to validate them through patient and staff usability testing. [Usability work](../../governance/path-to-production.md#people-and-content)

| Service or project | Question its guidance helped identify |
|---|---|
| Wales · [NHS Wales App](https://apphelp.nhs.wales/help/appointments/hospital-appointments/) | What should I do when I have a hospital letter but cannot see the appointment online? |
| Brazil · [Ministry of Health, Meu SUS Digital](https://www.gov.br/saude/pt-br/composicao/seidigi/meususdigital/perguntas-e-respostas/cidadao/8-e-possivel-marcar-consultas) | Who can book a first appointment online, and whom do I ask if that option is missing? |
| Singapore · [HealthHub](https://support.healthhub.sg/hc/en-us/articles/15756003474201-What-can-I-do-on-behalf-of-my-care-recipient-in-HealthHub) | Which appointment actions can a carer take for someone else? |
| Canada · [University Health Network, myUHN](https://www.uhn.ca/PatientsFamilies/myUHN/Pages/myUHN_faq.aspx) | How do I respond to an earlier appointment offer or arrange a video visit? |
| Australia · [Mackay Hospital and Health Service](https://www.mackay.health.qld.gov.au/patients-and-visitors/outpatient-appointments) | What happens if I cannot attend, and how do I arrange travel or interpreting support? |
| Open-source hospital software · [Bahmni appointment list](https://bahmni.atlassian.net/wiki/spaces/BAH/pages/299958294) | Where can booking staff check appointment status and communication needs? |
