# A deployer in the European Union (DRAFT)

**Status: a first map, written 2026-12-10 from the code and public summaries of the law. It has not been read by a lawyer, a data protection officer or a regulatory specialist, and it is not legal advice.** Article numbers and dates are given so that a reader can check them against EUR-Lex; several dates below have moved once already and may move again. The owner said on 2026-12-10 that a deployer in the European Union is expected. Which Member State, which organisation and which languages are not yet known (open question 25), and much of what follows depends on the answer, because health care, professional secrecy, record retention and identity schemes are set nationally.

The system was first written for the NHS in Wales, and its assurance documents are British: the DTAC self-assessment, DCB0129, UK GDPR, PECR. None of those applies in the Union. The core is meant to have no home country (NFR-26); this page lists where that already holds, and where it does not.

## What applies, and where the PAS stands

| Rule | Why it applies | What the PAS has | Gap | Task |
|---|---|---|---|---|
| **GDPR**, Regulation (EU) 2016/679 | Appointments, waits and admissions are data concerning health (Art. 9). The deploying organisation is the controller | Audit of every change and of reads of a record; consent and opt-out records; a subject access export of everything held (Art. 15, FR-238); a log of what was disclosed to whom (FR-239); masking; a personal-data inventory kept true by a test (NFR-12); drafts of a DPIA (Art. 35), a record of processing (Art. 30) and a retention schedule | The drafts cite UK law and the UK regulator. No data protection officer has read them (Art. 37 to 39). No disposal job and no record hold exist, so storage limitation (Art. 5(1)(e)) and restriction (Art. 18) are procedure only (OFH-3). A breach procedure is drafted, not exercised ([`operations/incident-response.md`](../operations/incident-response.md); Art. 33: 72 hours to the authority). Rectification belongs to `person-service` | EU-2, OFH-3 |
| **National health and secrecy law** | Retention periods, who may see a record, and professional secrecy differ in every Member State | The retention schedule's periods are marked as placeholders | Everything: nothing national is written | EU-1 |
| **ePrivacy Directive** 2002/58/EC, as each state transposed it | Storage on a person's device; unsolicited messages | The UI stores only what the service needs or the person chose, and `/privacy` lists each item; opt-outs, quiet hours and a marketing-consent check sit at the one point every message passes | The written rules cite PECR (`messaging-rules.md`); the national transposition decides the detail | EU-2 |
| **Medical Device Regulation**, (EU) 2017/745, with guidance MDCG 2019-11 | Software with a medical purpose is a device. Administrative software is not; software that drives a clinical decision may be | The scope says administrative, not clinical (`spec/02-scope.md`): no diagnosis, dose or care plan. Triage categories and suspected conditions are recorded, never computed | No written qualification against MDCG 2019-11. The optional no-show score and the recorded triage category are the two features a regulator would ask about. The British clinical-safety standard has no Union equivalent, so the hazard log stands on ISO 14971 alone (`risk-management-iso-14971.md`) | EU-3 |
| **AI Act**, Regulation (EU) 2024/1689 | It covers "AI systems"; some uses in access to essential public services, health care included, are high-risk (Annex III) | The no-show score is a transparent weighted sum with fixed, published weights, off by default, shown as a band with reasons, used only to add a phone call (NFR-11), and gated on a named fairness reviewer and a safety reviewer | No written assessment of whether the score is an AI system at all under Art. 3(1), or high-risk if it is. The application dates for high-risk systems have been under revision during 2026 | EU-4 |
| **NIS2**, Directive (EU) 2022/2555, as each state transposed it | Health care providers are in Annex I; the deployer is likely an essential or important entity, and its suppliers come into scope through its supply-chain duties | Security policy and private reporting (`SECURITY.md`), SBOMs with every release, dependency advisories checked on every push, per-user tokens, a restore drill, metrics, a cryptography inventory | An incident procedure with the directive's clocks is drafted ([`operations/incident-response.md`](../operations/incident-response.md)) and not exercised; it lists what the software cannot do in an incident. No outside penetration test (DTAC-10). Availability target not set | EU-5 |
| **European Health Data Space**, Regulation (EU) 2025/327 | It sets duties for electronic health record systems and for making health data available, in stages from 2027 into the 2030s | FHIR R5 and R4, IHE Scheduling, HL7 v2, a pseudonymised bulk export, a privacy-safe aggregate feed | Researched, not legally read ([`european-health-data-space.md`](european-health-data-space.md)): probably not an "EHR system" while it holds nothing clinical, with admission and discharge records the open question; the exchange format is due by 26 March 2027 and discharge reports apply from 2031. The hospital's duty to provide administrative data for secondary use starts in March 2029 | EU-6, EU-10 |
| **Accessibility**: Directive (EU) 2016/2102 for public bodies, Directive (EU) 2019/882, harmonised standard EN 301 549 | A public hospital's patient portal is a public-sector website | WCAG 2.2 AA checked by axe on every route at two viewports in light and dark; keyboard, reflow and text-spacing tests; a draft statement | No audit by people, and the draft statement was written for DTAC, not to the Union's model accessibility statement (Implementing Decision (EU) 2018/1523). EN 301 549 has clauses beyond WCAG that nobody has checked | EU-7 |
| **eIDAS**, Regulation (EU) 910/2014 as amended by (EU) 2024/1183 | Patients will expect to sign in with a national eID or the European Digital Identity Wallet | Sign-in is OpenID Connect, so any provider that speaks it can be configured; an identity check records its method as `digital_identity` and names the scheme (`provider`), and identifier schemes are a registry, not the NHS number | No eID or wallet has been tried. The shipped realm is a development one | EU-8 |
| **Cyber Resilience Act**, Regulation (EU) 2024/2847 | It reaches whoever places software on the Union market; open-source projects and their stewards have a lighter, separate position | Vulnerability reporting route, SBOMs, signed provenance for images | Not assessed: whether anyone is a manufacturer or a steward here, and for a deployer who takes the code and runs it, who that is. Reporting duties began in September 2026; most of the rest applies from December 2027 | EU-9 |
| **Transfers outside the Union**, GDPR Chapter V | Any processor or carrier outside the EEA | The software calls no outside service unless configured; no carrier is integrated; hosting is the deployer's choice | A carrier, a transport provider or an identity provider chosen later may be outside the EEA; the maintainers are not established in the Union | EU-1 |

## What already fits a Union deployment

- **No home country in the core.** Phone numbers are E.164 with an operator-set country code; every amount carries an ISO 4217 currency; addresses do not require a postcode; the time zone is an IANA name with no default (NFR-41); the suspected-conditions profile defaults to `generic`, with no national list (`national-assumptions.md`).
- **Languages.** The UI ships catalogues for Danish, Dutch, French, German, Italian, Portuguese, Spanish and Swedish among others, with locale-prefixed addresses. **All are unreviewed first drafts** (`translation-review.md`), and the Union has 24 official languages; the deployer's is not yet known.
- **International standards at the edge.** FHIR, HL7 v2 and IHE, not a national message set. The one national FHIR profile shipped is Welsh, and it is an adapter at `/fhir/r4`.
- **Post-quantum planning** already follows the Union's coordinated roadmap as one of its sources (`spec/post-quantum-cryptography/index.md`).

## What does not fit yet, in the code

These are in [`national-assumptions.md`](national-assumptions.md) and stay open:

- The texts the PAS writes itself (the reply to a patient's text, the pages behind a link, the phone menu) exist in English and Welsh only (finding 4). Since 2026-12-10 the date in a reminder or an offer is in the language of the template it goes into (FR-246).
- Default message wording is required in English and Welsh only (finding 6).
- The waiting-time clock is named and shaped after the British referral-to-treatment rules, with 18 weeks as its default (finding 5). A Member State's waiting-time guarantee would be a second rule set.
- Triage is coded with British SNOMED concepts and one triage system (finding 7).
- A person's name is assumed to be family and given in the HL7 v2 encoder and the UI (finding 10).
- The compliance wording in the code and the documents is British (finding 11).

## The order to work in

1. **Name the deployer's Member State, controller and data protection officer** (EU-1). Nothing else can be finished without them.
2. **Rewrite the data protection drafts against the GDPR and that state's law** (EU-2), and write the medical-device and AI Act positions (EU-3, EU-4) with a regulatory specialist. These take longest and block a pilot.
3. **The code that a first Union patient would notice:** the reply texts and default wording in their language (QUAL-40 findings 4 and 6; the date in a reminder is done, FR-246), then the waiting-time rule set if the service uses one.
4. **Security assurance the deployer's own NIS2 duties will demand of a supplier:** the incident procedure, the [statement of measures against Article 21](nis2-security-measures.md) (both drafted), an outside test (EU-5, DTAC-10). A supplier that sells, hosts or supports the PAS is likely a manufacturer under the Cyber Resilience Act, whose reporting duty has applied since 11 September 2026 ([`cyber-resilience-act.md`](cyber-resilience-act.md), EU-9).
5. **Watch, do not build yet:** the European Health Data Space and the Cyber Resilience Act, until someone qualified says what they ask of a PAS ([`european-health-data-space.md`](european-health-data-space.md), [`cyber-resilience-act.md`](cyber-resilience-act.md)).

## Sources

Read or searched 2026-12-10; summaries, not the legal texts, except where EUR-Lex is named.

- GDPR: <https://eur-lex.europa.eu/eli/reg/2016/679/oj>
- NIS2: <https://eur-lex.europa.eu/eli/dir/2022/2555/oj>; ENISA on the 24-hour and 72-hour notifications: <https://www.enisa.europa.eu/topics/national-cyber-security-strategies/ncss-map/national-cyber-security-strategies-interactive-map/national-implementation/incident-reporting-mechanisms>
- European Health Data Space: <https://health.ec.europa.eu/ehealth-digital-health-and-care/european-health-data-space-regulation-ehds_en>
- Software as a medical device, MDCG 2019-11: <https://health.ec.europa.eu/medical-devices-topics-interest/software-and-apps_de>
- AI Act timeline: <https://ai-act-service-desk.ec.europa.eu/en/ai-act/eu-ai-act-implementation-timeline>
- Cyber Resilience Act and open source: <https://www.linuxfoundation.org/blog/how-ospos-are-preparing-organizations-for-the-eu-cyber-resilience-act>
