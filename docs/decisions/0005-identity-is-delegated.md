# 5. The PAS holds ids, not people

**Status.** In force.

**Decision.** Who a patient or a member of staff *is* belongs to two other services, `person-service` and `worker-service`, reached over HTTP. The PAS stores their ids (`person_id`, `worker_id`) and the administrative facts it owns: bookings, waits, beds, letters ([`spec/01-purpose-and-vision.md`](../../spec/01-purpose-and-vision.md), principle 2).

**Why.**

- One master index. Two systems that each hold names and addresses drift apart, and a merge of two records must then be done twice.
- It keeps most demographic data out of this database, which shortens the personal-data inventory and the list of what a breach here could expose.
- It keeps the core neutral about national identifiers: an NHS number, or any other scheme, is the identity service's business (NFR-26).

**What follows.** A fresh installation has no people, so its lists are empty until those services are connected: the [first-appointment tutorial](../tutorials/first-appointment.md) works with a bare id for that reason. Patient search answers `503` without `person-service`. A merge upstream arrives as a signed webhook and is applied here. Anything that needs a name or a contact point (a letter, a reminder) depends on the upstream service being reachable.

**Not recorded.** The contract with a national demographics service; that is open (WPAS-11, DTAC-8).
