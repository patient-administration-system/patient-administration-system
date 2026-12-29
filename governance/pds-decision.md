# Decision: the PAS validates NHS numbers and does not call WDS or PDS

**Status:** decided 2026-10-19 (DTAC-8). Review when person-service plans a PDS trace, or if the PAS ever
needs to *find* a patient by NHS number rather than receive one.

## What the PAS does

- `POST /api/validate/identifier`, with the NHS number's system (`https://fhir.nhs.uk/Id/nhs-number`), checks
  that a value is ten digits and that its last digit is the correct modulus-11 check digit of the first nine.
  It stores nothing. The NHS number is one identifier scheme among any (`identifiers::SCHEMES`, QUAL-40); this
  decision is about that scheme only.
- Creating or updating a patient through `/api/patients` or `/fhir/Patient` refuses a body whose `identifiers` include an NHS
  number (system `https://fhir.nhs.uk/Id/nhs-number`) that fails the check, before it reaches person-service.
- Nothing else about an NHS number is checked: not that it was ever issued, not that it belongs to the
  person it is attached to, not that the person is alive.

## Welsh identity and reconciliation (WPAS-11, 2026-12-29)

The PAS uses person-service as its master patient index (MPI). The Welsh Demographic Service (WDS) and
PDS are outside the PAS. Any national trace, correction or link to a national record belongs upstream.
The [research](../plan.md) did not establish a WDS API contract. This decision makes no assumption about
a feed being available, its freshness, or how an upstream service would verify a number.

1. **Validate locally.** The PAS checks the identifier system that person-service would receive. A number
   in an unrelated local system stays local even when it has ten digits. A validation success returns
   the system, normalised value, formatted value and `valid`. It creates no person and grants no access.
2. **Identify by UUID.** The owning service assigns the person id. The PAS uses that id for bookings
   and subsequent reads. A corrected number does not move appointments or trigger a merge.
3. **Reconcile messages.** HL7 v2 PID-3 and MRG-1 use the first number and its assigning authority
   (FR-257). A stored system URI counts even without an assigner. An unqualified number needs a
   matching date of birth on both sides in that case. Ambiguity gives AE for the sender to resolve.
   When both sides lack an issuer the existing local-number rule still applies. No national lookup
   resolves an ambiguity.
4. **Synchronise a merge.** The signed person-service merge event identifies the retired and surviving
   UUIDs. The PAS moves dependent rows, audits the move and ignores a replay (FR-270). A40 checks the retired
   record before creating a survivor (FR-257). An interrupted merge can be completed only when the upstream record names
   the intended survivor.

The [identifier route tests](../patient-administration-system-with-rust/tests/dtac8_identifier_schemes_test.rs)
exercise REST, FHIR and HL7 against a synthetic MPI. The [HL7 merge tests](../patient-administration-system-with-rust/tests/hub_hl7_changes_test.rs)
keep hospital numbers separate. The [merge event tests](../patient-administration-system-with-rust/tests/upstream_merge_webhook_test.rs)
check the UUID transfer, audit and replay. These tests cover the PAS contract only. A live national
integration needs a separate agreement and review.

## What the PAS does not do, and why

A look-up on the Personal Demographics Service (PDS) answers those questions. The PAS does not make one:

1. **It is not the PAS's data.** Patient demographics, including identifiers, are held by person-service
   (`spec/09`, "Not here"). A PDS trace belongs next to the record it would correct.
2. **It needs onboarding the PAS has not done.** PDS FHIR access needs an application registered with NHS
   England, an ODS code for the calling organisation, signed-in or application-restricted credentials, and a
   clinical-safety case for what happens when a trace is wrong or unavailable. None of that exists yet.
3. **A wrong trace is a patient-safety risk**, not a convenience (DCB0129, DTAC-1). It should be designed
   with the Clinical Safety Officer, not bolted on.

## Consequence to accept

A well-formed NHS number can still be someone else's, or unissued. Staff must not treat "valid" as "verified".
The endpoint's own wording says so ("well formed"), and so does its documentation.

## When to revisit

- person-service plans a WDS or PDS trace, a new reconciliation feed or a change to its merge contract.
- The PAS must match an inbound referral or reply to a patient by NHS number.
- A pilot site requires PDS verification as a condition of go-live.
