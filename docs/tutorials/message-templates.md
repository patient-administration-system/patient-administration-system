# Guide: writing a message to patients

A reminder, an offer of a freed slot and any message a member of staff sends are each rendered from a **template**: a subject and a body with placeholders, one per language. This guide shows what a template can say, how to check what it will cost as a text, and how to change one safely. Every call below but the last is run as written by `just demos` in CI, so it stays true; the answers shown are what a development server gave on 2026-12-11.

**Development only.** Use made-up data. `BASE` is the API (default `http://localhost:8080`). If the API was started with `PAS_REQUIRE_AUTH=true`, add `-H "Authorization: Bearer $(cat .dev-auth/service.token)"` to each call.

## What you can do without the person service

A fresh installation holds no people ([first-appointment tutorial](first-appointment.md)), so it cannot render a message *for someone*: `POST /api/letters/preview` and `POST /api/letters/generate` answer `503` until `PERSON_SERVICE_URL` points at a person service. Everything else here works on a fresh installation.

## 1. Read the templates that are there

```sh
curl -s "$BASE/api/letter-templates?limit=5" | jq '.data[] | {name, locale, channels, body_tera}'
```

The server makes five messages when it starts, each in English (`en-001`) and Welsh (`cy-001`), so that you can read and change their wording before any is sent: `appointment_reminder`, `appointment_reminder_second`, `appointment_reminder_final`, `slot_offer` and `appointment_moved` (sent when another system moves an appointment). Templates that share a `name` are the language versions of one message. The Welsh wording is a first draft that a fluent speaker has not reviewed. A version you have changed is never put back to the built-in words, and one you have switched off stays off.

## 2. What a template can say

Templates are written in [Tera](https://keats.github.io/tera/), which looks like Jinja: `{{ value }}` prints a value, `{% if value %}…{% endif %}` includes text only when the value is there, and `{{ value | default(value="") }}` prints nothing when it is missing.

| Placeholder | What it is | When it is there |
|---|---|---|
| `patient.name.given` | What to call them: the name they go by when the record has one (many people go by a middle name), else the first given name; for someone known by one name, that name. Always one piece of text | Always (empty when the record has no usable name) |
| `patient.name.middle` | The given names after the first | Always (may be empty) |
| `patient.name.family` | The family name | Always (may be empty) |
| `patient.name.text` | The whole name as one piece | Always (may be empty) |
| `patient.name.given_names` | Every given name as recorded, as a list: `{{ patient.name.given_names[0] }}` | Always (may be an empty list) |
| `patient.…` | Anything else on the person record, as the person service sends it | Depends on the record |
| `appointment.when` | The date and time on the clinic's clock (`PAS_TIMEZONE`), with the day and month named in the template's language | Reminders |
| `appointment.start`, `appointment.end`, `appointment.id`, `appointment.reason` | The raw values. `reason` is what staff typed and may be clinical: **do not put it in a text or an email** | Reminders |
| `appointment.place`, `appointment.clinician_name` | Where the visit is and whom it is with, as the hospital system that booked it wrote them. Write `{% if appointment.place %}…{% endif %}` around them. A department's name can say what the visit is about: **leave it out of a text or an email unless you know that it cannot** | Reminders, for a visit another system booked by HL7 v2 and gave a place or a clinician |
| `reply_url` | A single-use link to confirm, cancel or ask to change | Reminders, when `PAS_LINK_BASE_URL` is set |
| `offer.when`, `offer.minutes`, `offer_url` | The freed slot's time, how long the offer lasts, and the link to take it | Slot offers |
| `portal_url` | The patient's message page in the portal | When `PAS_PORTAL_URL` is set |

A message a member of staff sends with `POST /api/letters/generate` can carry more: whatever is in the request's `extra` object becomes a placeholder of that name. A template lists the placeholders it cannot do without in `required_variables`, and a send that lacks one is refused and names it.

Text, WhatsApp and email leave the building, so a template for them must not carry clinical detail ([`governance/messaging-rules.md`](../../governance/messaging-rules.md)). Say that there is an appointment and when; put anything more in the portal and send `portal_url`.

## 3. Check what a body costs as a text

A text is charged by the segment, and one character outside the basic alphabet makes the whole message use a longer encoding. Check before you save:

```sh
curl -s -X POST "$BASE/api/letter-templates/check-sms" -H 'content-type: application/json' -d '{
  "locale": "en-001",
  "body_tera": "Hello {{ patient.name.given }}, your appointment is on {{ appointment.when }}. Reply Y to confirm or N to cancel."
}' | jq .data
```

```json
{ "encoding": "gsm7", "forced_by": null, "segments": 1, "units": 87 }
```

The same message in Welsh with one `ŵ` in it:

```json
{ "encoding": "ucs2", "forced_by": "ŵ", "segments": 2, "units": 118 }
```

`forced_by` names the character that made it cost double. The body is rendered with typical values (a patient called Ffion Williams, a date in the template's language), so a real message will differ by a few characters. A body with a placeholder the sample does not have (one of your own from `extra`) cannot be costed this way and the answer says so. A mistake in the template is reported with its place:

```text
Validation error: body_tera: error: Unexpected end of input
 --> t:1:28
1 | Hello {{ patient.name.given
```

## 4. Add a message of your own, in every language at once

Every active template must exist in each required language (`PAS_REQUIRED_LOCALES`, default `en-001,cy-001`), so that no patient gets a message in a language they did not ask for because nobody wrote theirs. Create the versions together:

```sh
curl -s -X POST "$BASE/api/letter-template-groups" -H 'content-type: application/json' -H 'x-user-id: you' -d '{
  "name": "clinic_moved",
  "channels": ["sms", "email"],
  "required_variables": ["appointment"],
  "variants": [
    { "locale": "en-001", "subject": "Your clinic has moved",
      "body_tera": "Hello {{ patient.name.given }}, your appointment on {{ appointment.when }} is now at the Riverside building." },
    { "locale": "cy-001", "subject": "Mae eich clinig wedi symud",
      "body_tera": "Helo {{ patient.name.given }}, mae eich apwyntiad ar {{ appointment.when }} bellach yn adeilad Glan yr Afon." }
  ]
}' | jq '.data.variants[] | {locale: .template.locale, id: .template.id, sms}'
```

The answer gives each version's id and what it costs as a text. Leave a language out and nothing is saved:

```text
template "clinic_moved" would be active without a cy-001 version; every active template needs en-001 and cy-001
```

A deployment outside Wales sets `PAS_REQUIRED_LOCALES` to its own languages. When a message is sent, the patient's preferred language picks the version; without one, the first required language is used. The day and month in `appointment.when` are named in the template's language for any language Unicode has names for.

## 5. Change a template without overwriting someone else's change

Read it first and keep the `ETag` the answer carries; send it back as `If-Match` with the whole template:

```sh
id=…   # from step 4
etag=$(curl -s -D - -o /dev/null "$BASE/api/letter-templates/$id" | tr -d '\r' | awk 'tolower($1)=="etag:" {print $2}')
curl -s "$BASE/api/letter-templates/$id" | jq '.data | .body_tera += " Reply HELP to talk to us."' \
  | curl -s -X PUT "$BASE/api/letter-templates/$id" -H 'content-type: application/json' -H 'x-user-id: you' \
      -H "If-Match: $etag" -d @- | jq .data.body_tera
```

Without `If-Match` the answer is `428`; with an `ETag` that is no longer current it is `412` ("the letter template has changed since it was read; read it again"). A body that is not valid Tera is refused with `400` and its place, so a typing mistake is found when you save and not when a reminder fails to send. Every change is in the audit log.

## 6. See it as one patient would (needs the person service)

```sh
curl -s -X POST "$BASE/api/letters/preview" -H 'content-type: application/json' -d '{
  "template_id": "…", "person_id": "…",
  "extra": { "appointment": { "when": "Tue 3 Nov 09:30" } }
}' | jq .data
```

The preview renders exactly as a send would, with that person's name, and stores and sends nothing. It answers with the subject, the body, the language and the cost as a text. This step was **not** run for this guide: the development setup has no person service.

## If something goes wrong with messages

One call stops every outgoing message to patients, on every channel but print, until you resume: see "Messages are going to the wrong people" in [`operations/incident-response.md`](../../operations/incident-response.md).

## What this guide does not cover

- WhatsApp needs each template approved by the provider and recorded (`PUT /api/letter-templates/{id}/whatsapp-approval`), and the patient's opt-in.
- Quiet hours, opt-outs and the kinds of message a patient may refuse: [`governance/messaging-rules.md`](../../governance/messaging-rules.md).
- There is no page in the staff UI for editing templates; it is the API.
- A template created on its own with `POST /api/letter-templates` is not shown here; the group call is the one that keeps the languages together.
