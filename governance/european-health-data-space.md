# The European Health Data Space and the PAS (DRAFT)

**Status: researched 2026-12-18 from the regulation's text and the Commission's published questions and answers (EU-6). No lawyer or regulatory specialist has read it, and it is not legal advice.** The regulation is (EU) 2025/327. It entered into force in March 2025 and applies in stages from 26 March 2027.

## The short answer

- **As it stands, the PAS is probably not an "EHR system", but the edge is close.** Scheduling is outside by the Commission's own example. Admission and discharge records are the part a regulator would ask about.
- **Nothing needs building now.** The exchange format is not yet law, and the category nearest to the PAS, discharge reports, applies from 26 March 2031.
- **A hospital has a separate duty that the PAS will feed:** making some administrative data available for research and policy (secondary use), most of it from 26 March 2029.

## Is the PAS an EHR system?

Article 2(2)(k) asks two things of a system: that it lets data in a *priority category* be "stored, intermediated, exported, imported, converted, edited or viewed", and that its manufacturer intends it for healthcare providers "when providing patient care", or for patients reading their own data. One category is enough. Article 14(1) lists six:

| Priority category | Applies from | In the PAS? |
|---|---|---|
| (a) Patient summaries | 26 March 2029 | No summary. The PAS does hold items that Annex I lists inside one (contact details, insurance), and none of its clinical items: no allergies, problems, medicines or results |
| (b) Electronic prescriptions, (c) dispensations | 26 March 2029 | No |
| (d) Imaging studies and reports, (e) test results | 26 March 2031 | No |
| (f) Discharge reports | 26 March 2031 | **The question.** Annex I: data "related to a healthcare encounter or episode of care and including essential information about admission, treatment and discharge". The PAS holds the admission, the transfers, the discharge time, a disposition and free-text notes. It holds nothing about treatment and produces no report |

**For "not an EHR system".** The Commission's answers (question 22, updated 26 March 2026) say a system that only processes other data, "such as a system for patients to book appointments", is not one, and list a scheduling system for appointments with a general practitioner and an administrative billing system as out of scope. The scope of the PAS is administrative ([`spec/02-scope.md`](../spec/02-scope.md)).

**Against.** The same answer calls the definition "deliberately broad", says it reaches the systems that feed a hospital information system, and describes systems used when treating patients as running "up to a patient management system". A billing system comes into scope if it processes diagnoses. Nobody has said which side an admission, transfer and discharge record falls on.

**What would move the PAS inside,** so each is a question for a specialist before it is built:

- a diagnosis, procedure, allergy, medicine or result, stored or only passed on, in a field or an HL7 v2 segment;
- a discharge letter or report made, kept or forwarded here (WPAS-6, OEMR-11);
- clinical text in the discharge notes, which are free text and which nothing in the software limits to administrative use;
- describing the product as a health record, or the portal as a way to read one.

## If it were an EHR system

- **Who carries the duties.** The manufacturer (Article 30). A system made and used inside a health institution, or offered as a service, counts as put into service (Article 26(2)); for those, Chapter III applies from 26 March 2031. Who is the manufacturer of openly published software is the question [`cyber-resilience-act.md`](cyber-resilience-act.md) already raises, and it is open here too.
- **Two software components** (Article 25, Annex II), with technical documentation and tests in a European testing environment:

| Component | Asks for | The PAS today |
|---|---|---|
| Interoperability | Give out and accept priority-category data in the European format. The format need not be used internally | FHIR R5 and R4, not the European profiles |
| Logging | For each access: the provider or person who accessed, whose data, the categories, the date and time, and the origin of the data | A `read` audit row for each successful read of one patient's record, with the user, the patient, the route and the time (FR-190). It records no data category and no origin |

## What the exchange format asks of the FHIR surfaces

Nothing yet. The Commission must set the format by implementing act by 26 March 2027 (Article 15(1)). A search on 2026-12-18 found no adopted act.

The likely shape is public. HL7 Europe published its Hospital Discharge Report guide, version 1.0.0, on 16 October 2026, on **FHIR R4** (4.0.1). Compared with its `Encounter` profile:

- The PAS sends R4 at `/fhir/r4`, under the Welsh profile. Its main FHIR surface is R5, so a European adapter would be a second R4 one.
- The profile has places for the urgency of admission, the admission source, the discharge destination and disposition, the locations with their dates and the responsible organisation. The PAS `Encounter` sends the status, class, patient, period, practitioner and reason only. The PAS stores the disposition and the bed moves, and sends neither in an `Encounter`.
- A discharge report is a document with clinical sections. The PAS could supply its admission details to the system that writes it; it could not write it.

## Secondary use: the hospital's duty

Chapter IV makes health data holders provide listed data to a national health data access body. The list includes "healthcare-related administrative data" (Article 51(1)(e)), from 26 March 2029. The holder is the organisation that runs the PAS, not the software. Microenterprises are exempt unless national law says otherwise (Article 50). The pseudonymised bulk export (OEMR-7) and the aggregate feed (CAP-11) are starting points; neither has been compared with what an access body will ask for, because the templates and dataset descriptions are also due by 26 March 2027.

## What to do, and when

1. **Keep the boundary that gives the answer above:** no clinical content. It is already the scope; this is one more reason for it.
2. **After the Article 15(1) act is published, due by 26 March 2027:** compare it with this page (EU-10).
3. **Before a first deployment in the Union:** ask a regulatory specialist the admission and discharge question, together with EU-3.

## Sources

Read 2026-12-18:

- Regulation (EU) 2025/327, Official Journal L, 5.3.2025: Articles 2, 14, 15, 25, 26, 50, 51 and 105, Annexes I and II, recitals 44 and 112. The rest was not read. <http://data.europa.eu/eli/reg/2025/327/oj> (EUR-Lex refused an automated download, so the copy read was the Spanish health ministry's of the same Journal pages).
- European Commission, "Frequently Asked Questions on the European Health Data Space", updated 26 March 2026, questions 3 to 6, 22 and 23: <https://health.ec.europa.eu/document/download/4dd47ec2-71dd-49fc-b036-ad7c14f6ed68_en?filename=ehealth_ehds_qa_en.pdf>
- HL7 Europe Hospital Discharge Report 1.0.0, the `Encounter` profile in its package: <https://hl7.eu/fhir/hdr/>
