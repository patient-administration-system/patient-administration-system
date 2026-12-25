# Translation review (OPEN)

All non-English catalogues in `patient-administration-system-ui-with-svelte/src/lib/messages/` are **machine-drafted and unreviewed by a first-language speaker**. Structure (keys, placeholders) is test-enforced; wording is not.

| Locale | Drafted by | Reviewed by | Date | Status |
|---|---|---|---|---|
| `cy-001` Welsh | AI, this session | | | **Must be reviewed before patients see it** |
| `de-001`, `de-de` German | AI, this session | | | Unreviewed |
| `ar-001` Arabic | AI draft, then edited by the maintainer's tooling | | | Unreviewed |
| `es-001` Spanish | AI draft, then edited | | | Unreviewed |
| `fr-001` French | AI draft, then edited | | | Unreviewed |
| `hi-001` Hindi | AI draft, then edited | | | Unreviewed |
| `zh-001`, `zh-cn` Simplified Chinese | AI draft, then edited | | | Unreviewed |
| `ar-dz`, `ar-eg` Arabic (identical text to `ar-001`) | AI (Claude), first draft | | | Unreviewed |
| `bn-001`, `bn-bd`, `bn-in` Bengali (identical text) | AI (Claude), first draft | | | Unreviewed |
| `cy-ar`, `cy-gb` Welsh (identical text to `cy-001`) | AI (Claude), first draft | | | Unreviewed |
| `da-001` Danish | AI (Claude), first draft | | | Unreviewed |
| `de-at` German (identical text to `de-001`, `de-de`) | AI (Claude), first draft | | | Unreviewed |
| `en-gb` English (identical text to `en-001`) | AI (Claude), first draft | | | Unreviewed |
| `en-us` English | AI (Claude), first draft | | | Unreviewed |
| `es-es` Spanish | AI (Claude), first draft | | | Unreviewed |
| `es-mx` Spanish | AI (Claude), first draft | | | Unreviewed |
| `fr-ca` French | AI (Claude), first draft | | | Unreviewed |
| `fr-fr` French (identical text to `fr-001`) | AI (Claude), first draft | | | Unreviewed |
| `hi-in` Hindi (identical text to `hi-001`) | AI (Claude), first draft | | | Unreviewed |
| `hi-np` Hindi | AI (Claude), first draft | | | Unreviewed |
| `id-001`, `id-id`, `id-my` Indonesian (identical text) | AI (Claude), first draft | | | Unreviewed |
| `it-001`, `it-it` Italian (identical text) | AI (Claude), first draft | | | Unreviewed |
| `ja-001`, `ja-jp` Japanese (identical text) | AI (Claude), first draft | | | Unreviewed |
| `ko-001`, `ko-kr` Korean (identical text) | AI (Claude), first draft | | | Unreviewed |
| `nl-001`, `nl-nl` Dutch (identical text) | AI (Claude), first draft | | | Unreviewed |
| `pt-001`, `pt-br` Portuguese (identical text) | AI (Claude), first draft | | | Unreviewed |
| `pt-pt` Portuguese | AI (Claude), first draft | | | Unreviewed |
| `ru-001`, `ru-by`, `ru-ru` Russian (identical text) | AI (Claude), first draft | | | Unreviewed |
| `sv-001`, `sv-se` Swedish (identical text) | AI (Claude), first draft | | | Unreviewed |
| `sw-001`, `sw-tz` Swahili (identical text) | AI (Claude), first draft | | | Unreviewed |
| `ur-001` Urdu | AI (Claude), first draft | | | Unreviewed |
| `vi-001`, `vi-vn` Vietnamese (identical text) | AI (Claude), first draft | | | Unreviewed |
| `zh-tw` Traditional Chinese | AI (Claude), first draft | | | Unreviewed |

## Review these first (FND-114)

The audit of 2026-12-22 found these saying something else than the English. They were corrected on 2026-12-23 by the AI, not by a fluent speaker, so they come first.

| Language | String | What was wrong | Reviewed by |
|---|---|---|---|
| Arabic | `admin.pause.paused` | Said that the pause is not affected by printed letters, the wrong way round | |
| Hindi | `error.502` | Said that the service depends on the page | |
| Welsh | `work.kind.absence_rebook` | Said "neither the clinician nor the room" for "the clinician or the room" | |
| Welsh | `waits.never` | "Erioed" alone can be "ever" or "never"; now "Heb ofyn erioed" (never asked) | |
| Portuguese (both) | `waits.col.last`, `enquiry.title`, `insp.intro` | "Consulta" is also an appointment, so "Last asked" read as "Last appointment" | |
| Spanish, French | `insp.intro` | The same: "consulta", "consultation" for a look at the page | |
| Welsh, Arabic, Hindi, Danish, Spanish, French, Italian, Russian, Swedish, Swahili, Urdu, Chinese (both) | `work.kind.validation` | "Check that the patient still needs to wait" presumes the answer; now "check whether". The English is changed too | |

## One form of address for each language

A test keeps to it (`tests/unit/i18n.test.ts`). The text messages use the same form.

| Language | Form | Note |
|---|---|---|
| Arabic | Singular imperative | |
| Bengali | আপনি | |
| Danish | du | The pages said "De" and the text messages "du"; the pages were changed on 2026-12-23. Confirm |
| Dutch | u | |
| French | vous | |
| German | Sie | |
| Hindi, Urdu | आप, آپ | |
| Indonesian | Anda | |
| Italian | Lei in sentences | Buttons keep the short form that software uses ("Accedi", "Salva"). Confirm |
| Japanese, Korean | Polite form | |
| Portuguese | o senhor ou a senhora | Long; in Brazil "você" may be more usual. `pt-001` and `pt-br` are Brazilian, `pt-pt` is European. The text messages have one Portuguese wording for both. Confirm |
| Russian | вы | |
| Spanish | usted | |
| Swahili | Singular | |
| Swedish | du | |
| Vietnamese | quý vị | |
| Welsh | chi | |
| Chinese | 您 | |

**A question for the owner:** `hi-np` is Hindi with one Nepali word (बिरामी, patient). Is it meant to be Nepali?

## Doubts raised while drafting (for the reviewer)

- **"Two-week wait"** (`priority.two_week_wait`) is an NHS England term for the urgent cancer referral pathway. No established term exists in Arabic, Hindi, Chinese, Spanish or French; every rendering is a literal attempt.
- **Calendar "previous/next {view}"** is built as "Previous: {view}" in Spanish, French, Arabic and Chinese to avoid gender and number agreement with a variable view name. A reviewer may prefer separate strings per view.
- **`calendar.agenda`** ("a list of upcoming items") is kept as "Agenda" in Welsh, German, Spanish and French; changed to a list-of-appointments sense in Arabic, Hindi and Chinese. Confirm.
- **Hindi** uses common transliterated terms (अपॉइंटमेंट, टेम्पलेट, चैनल, पोर्टल, वेरिएबल, कॉपी). A reviewer may prefer pure Hindi, for example "नियुक्ति".
- **Chinese** `waitlist.*` uses 等候名单 (waiting for treatment) rather than 候诊 (waiting to be seen). `patients.search` says 编号 rather than 标识符.
- **Welsh**: terminology follows NHS Wales usage as the drafter understood it (for example "apwyntiad", "Rhestr aros", "Porth diogel"). Mutations and register need a first-language check. `signin.error.idle` is colloquial.
- **German** uses "Sie" and inclusive wording ("Patientinnen und Patienten") in running text and "Patienten" in headings.
- **Product name** ("Patient Administration System") is translated literally in every language; it is not an established name.
- **Gender**: Spanish and French status words agree with "cita" (feminine) and "rendez-vous" (masculine) respectively.

- **Suspected conditions and tumour sites (WPAS, 2026-11-09).** The condition names and the 15 Welsh primary cancer sites are medical terms drafted without a clinician. Check them against each language's usual clinical terms: in Welsh, "Cyflyrau a amheuir" and "Gastroberfeddol uchaf/isaf"; in Hindi, the transliterated "ऑब्स्ट्रक्टिव स्लीप एप्निया"; in Arabic, "انقطاع النفس الانسدادي النومي". "Diabetes" (Welsh, German, Spanish), "Sarcoma" (Welsh, Spanish) and "Cancer" (French) are the same word as in English and are allow-listed as such. Added with WPAS-8: the types of diabetes and dementia of the `generic` profile, and "Type or site"; "Dementia" (Welsh) and "Type 1"/"Type 2" (French) are allow-listed as the same word.

- **Theme menu (UI-4, 2026-11-15).** `app.theme.*`: the menu name and Follow this device, Light, Dark. German uses "Farbschema" and "Wie dieses Gerät"; Arabic uses المظهر (appearance) for the menu; Hindi थीम is transliterated. First drafts.

- **Appointment and message pages (PA-14, 2026-11-27).** `myAppointments.upcoming`, `.past`, `.older`, `.noUpcoming` and `myMessages.older`: the headings for visits to come and earlier ones, and the links to older pages. First drafts.

- **Clinic time zone note (PA-13, 2026-11-27).** `time.zoneNote`: "Times are shown on the clinic's clock ({zone})", with the zone's IANA name (for example `Europe/London`) untranslated. First drafts.
- **No time zone set (NFR-41, 2026-12-05).** `error.timeZone`: "No time zone is set, so times cannot be shown or entered. Ask your system administrator to set one." First drafts in every language.

- **Privacy page (UI-4, 2026-11-16).** `privacy.*` and `app.privacy`, in the UI and as a page on the public website in five languages. It names the cookies (`theme`, `locale`) and storage keys as code, untranslated. A reviewer should check that each translation says no more and no less than the English about what is kept and for how long. First drafts.

- **Work queue (TSC-1, 2026-11-18).** `work.*` and `nav.work`: first drafts, by the AI, of the staff work queue page and its reminders. "Queue" is rendered as a list in German ("Arbeitsliste", "Liste") and Welsh uses "ciw"; check both read naturally to staff. The five kinds of work repeat terms already in the catalogues (call, follow-up, waiting-list validation, communication needs, tolerance), so they should match the reviewer's choices there.
- **Transport, call kinds and saved views in the other languages (REC-1, 2026-12-05).** `home.transport*`, `work.kind.absence_rebook`, `work.kind.unreached`, `work.saved*`, `work.done.*`, `work.error.name`, and the appointment, message and time-zone strings above: added by the AI, as first drafts, to the languages that GitHub's `main` did not yet have. Regional variants copy their base language; `pt-pt` differs slightly from `pt-br`.
- **The no-outcome work item in every language (OEMR-4, 2026-12-09).** `work.kind.no_outcome`: added by the AI, as first drafts, to every language. Regional variants copy their base language; `pt-pt` and `zh-tw` differ from `pt-br` and `zh-cn`.
- **The overdue follow-up work item in every language (OEMR-13, 2026-12-09).** `work.kind.follow_up_overdue`: added by the AI, as first drafts, to every language. Regional variants copy their base language; `pt-pt` and `zh-tw` differ from `pt-br` and `zh-cn`.
- **The overlapping visits work item in every language (WPAS-27, 2026-12-23).** `work.kind.overlapping_visits`: added by the AI, as first drafts, to every language. Regional variants copy their base language; `pt-pt` and `zh-tw` differ from `pt-br` and `zh-cn`.
- **The template editor in every language (UI-8, 2026-12-18).** `admin.edit`, `admin.cancel`, `admin.close`, `admin.inactive`: added by the AI, as first drafts, to every language. "Cancel" here means drop the edit, not cancel an appointment. Regional variants copy their base language; `zh-tw` differs from `zh-cn`.
- **Statuses, history entries and report groups (FND-56, 2026-12-23).** `referral.*`, `pathway.*`, `letter.*`, `stop.*`, `insp.value.*`, `history.*`, `text.*`, `outcome.*`, `step.*` and `why.*`, 86 strings: added by the AI, as first drafts, to every language. Staff read them, not patients. `history.text` joins two of them ("Text from the patient: wants to cancel"), so check that the phrases of `text.*` read well after it. Regional variants copy their base language; `pt-pt`, `zh-tw` and one string of `fr-ca` differ.
- **The "Goes by" column (FR-283, 2026-12-25).** `col.goesBy`: the heading of a column that holds the name a person goes by day to day, which staff should call them by. Added by the AI, as first drafts, to every language, and read again by the AI on the same day. That changed Italian ("Nome usuale" for "Nome abituale", a fixed phrase in its place), Japanese (普段の呼び名 for 通称, which is also a registered legal alias), Russian ("Как обращаться", how to address them, for "Как называют") and `hi-np`, which had a Nepali phrase in a Hindi catalogue. Please check: it must not read as a nickname (Danish "Kaldenavn", Dutch "Roepnaam", Indonesian "Nama panggilan"), nor as a legal or a former name; Hindi प्रचलित नाम and Urdu معروف نام are close to "known as", and a plainer phrase may be better; French "Prénom usuel" is a given name only, which is what the column usually holds.

## How to record a review
Fill in the table above, commit, and keep the reviewer's name out of the repository if they prefer (initials and a date are enough).
