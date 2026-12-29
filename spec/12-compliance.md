# 12. Compliance

Honest status. The full assessment against the NHS Digital Technology Assessment Criteria v2.0 is [`docs/united-kingdom/national-health-service/digital-technology-assessment-criteria/2.0/index.md`](../docs/united-kingdom/national-health-service/digital-technology-assessment-criteria/2.0/index.md); it concludes the product would not pass today.

| Regime | Position |
|---|---|
| UK GDPR / Data Protection Act 2018 | Technical controls exist (audit, consent records, subject-access export, masking). A DPIA, data flow, record of processing and retention schedule are drafted and unreviewed ([`governance/dpia.md`](../governance/dpia.md)); no Data Protection Officer has signed them and no privacy notice for patients is written (DTAC-2) |
| HL7 FHIR R5 (`/fhir`) | Base FHIR 5.0.0 reads (`metadata`, `Appointment`, `Encounter`, `Slot`, `Schedule`, `Location`, `Coverage`, `Patient`, `Practitioner`, `Flag` and `Observation` searchsets, and `OperationOutcome`) pass the HL7 validator with 0 errors (`QUAL-39`, [`09-api-surface.md`](09-api-surface.md)). Not yet validated against a national R5 profile |
| ISO 14971 risk management | Not done, and may not apply (not judged a medical device). Mapping and gaps: [`governance/risk-management-iso-14971.md`](../governance/risk-management-iso-14971.md) |
| DCB0129 / DCB0160 clinical safety | Draft only: 23 hazards logged (all open) and closure rules enforced in CI (`spec/hazard/index.md`, `scripts/check-hazard-log.py`), but no Clinical Safety Officer is named and no Clinical Safety Case Report exists. See [`governance/clinical-safety.md`](../governance/clinical-safety.md) |
| Triage content licence (Manchester Triage System) | Not settled. The flowcharts and discriminators are licensed content (Wiley, for the Advanced Life Support Group and the Manchester Triage Group); a PAS that embeds them, or an in-house build, needs a licence. The PAS holds neither and only records a category assigned elsewhere; whether that needs a licence is open question 18, and no request to the licence holders is on record. See [`plan.md`](../plan.md#11-manchester-triage-system-research-2026-10-23) |
| DTAC | Self-assessed; fails C1, C2, C3 on missing artefacts |
| WCAG 2.2 AA | Automated checks only (NFR-6); no manual audit or published statement |
| PECR / consent to message | Technical controls built and tested (NFR-15, FR-49 to FR-52, FR-120 to FR-121, FR-142: opt-outs, quiet hours, marketing-consent check, WhatsApp opt-in gating); legal/DPO sign-off on channel consent wording still open |
| Storage on the person's device (PECR regulation 6, the ePrivacy rule) | The UI keeps only what the service needs or the person chose: the sign-in session and its 10-minute sign-in check, the language, and the theme once chosen. No analytics or advertising storage. `/privacy` lists each item, where, for how long and why (UI-4, 2026-11-16). Whether each counts as strictly necessary is for a deployment's data protection officer to confirm. |
| European Union (GDPR, MDR, AI Act, NIS2, EHDS, EN 301 549, eIDAS) | A deployer in the Union is expected (2026-12-10). **Not assessed by anyone qualified.** A first map of what applies, what exists and what is missing is [`governance/european-union.md`](../governance/european-union.md); the Member State, the controller and its data protection officer are not yet named (open question 25, EU-1). The rows above that name British rules (DTAC, DCB0129, PECR, UK GDPR) do not apply there |
| International regimes (GDPR, UK GDPR, HIPAA, PIPEDA/PHIPA, LGPD, POPIA, PDPA, APPI) | Technical controls are mapped across regimes in [`governance/regulatory-regime-map.md`](../governance/regulatory-regime-map.md) (QUAL-40 finding 11, draft; not legal advice). Legal bases, retention periods, breach clocks and clinical-safety sign-off belong to the deploying organisation |
| Data location | Decided by the deployer; the software calls no non-UK service at run time unless configured |

## Personal data

Every column holding personal data MUST appear in [`governance/personal-data-inventory.csv`](../governance/personal-data-inventory.csv). A test fails when one does not (NFR-12).

## Retention

See [`governance/retention-schedule.md`](../governance/retention-schedule.md). Audit rows are append-only and never deleted by the application, and since migration 82 the database refuses a change to one (NFR-46). That also means no disposal of old audit rows is possible yet (OFH-3).
