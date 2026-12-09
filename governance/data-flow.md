# Data flow (DRAFT)

```mermaid
flowchart LR
    P[Patient] -- browser --> UI[SvelteKit UI<br/>session cookie only]
    S[Staff / admin] -- browser --> UI
    UI -- OIDC --> KC[Keycloak<br/>accounts, roles, person_id]
    UI -- bearer token --> API[PAS API]
    API --> DB[(PostgreSQL<br/>appointments, encounters,<br/>letters, consents, audit)]
    API -- person_id --> PS[person-service<br/>demographics, contact points]
    API -- worker_id --> WS[worker-service]
    API -- reminders --> SND[Message senders<br/>email, SMS, WhatsApp,<br/>Apple Messages]
    API -- outbox --> EVT[HL7 v2 / webhook consumers]
    API --> PORTAL[(Portal inbox<br/>generated_letters, channel=portal)]
```

## What leaves the PAS, and when

| To | What | Trigger | Notes |
|---|---|---|---|
| Message sender (email/SMS/WhatsApp/Apple Messages) | Recipient address and rendered text | A reminder or a generated letter | **Today: log-only senders; nothing is sent.** When real senders exist, the text should carry no clinical detail and link to the portal |
| Event consumers | Event type and ids, per the outbox payload | Every state change | Payloads can contain personal data (see inventory: `free-text`) |
| Browser | Pages for the signed-in role only | A request | Tokens never leave the UI server |

## What the PAS does and does not hold

Core patient demographics, contact lists and staff records live in `person-service` and `worker-service`. The PAS stores opaque `person_id` and `worker_id` UUIDs plus specific operational communication/equity tables documented in [`personal-data-inventory.csv`](personal-data-inventory.csv): `patient_communication_profiles` (language preference and verified mobile number), `person_demographics` (coarse age/deprivation/ethnicity bands for privacy-safe analytics), `message_optouts`, `whatsapp_optins`, `reasonable_adjustments`, `identity_proofings`, and rendered `generated_letters`.

The iOS and Android patient apps hold demo data only and make no network calls until `NFR-35` is satisfied ([`../spec/mobile-apps/index.md`](../spec/mobile-apps/index.md)).

## Open

- Where each service is hosted (country) is a deployment decision. See the DPIA.
- Sub-processors (message carriers) are not chosen yet.
