# 6. A change, its audit row and its event commit together

**Status.** In force for audit (NFR-1, NFR-25). Partly in force for events: see below.

**Decision.** A state-changing call writes its change, an `audit_log` row and, where the change is published, an outbox event in one database transaction. A dispatcher forwards outbox events afterwards, retrying what may succeed later and dead-lettering what never can (NFR-32). When the audit row cannot be written, the change is refused.

**Why.**

- An administrative record is only as good as its history. "Where an administrative fact can affect safety, the system makes the wrong state hard to reach and the history impossible to erase" ([`spec/01-purpose-and-vision.md`](../../spec/01-purpose-and-vision.md)).
- Publishing to another system inside a request can succeed while the transaction fails, or the reverse. Writing the event to a table in the same transaction removes both cases: nothing is announced that did not happen, and nothing that happened goes unannounced.
- Three outcomes for anything that arrives or leaves (accepted, rejected, deferred) came from studying an HL7 v2 integration hub ([`plan.md`](../../plan.md) §19).

**What follows.** Multi-row changes take one transaction, by convention and by test (`tests/qual32_audit_outbox_test.rs`). Events for one aggregate are delivered in order, so a dead letter holds the later ones until a person replays or skips it.

**Not true as written.** NFR-2 says every state change writes an event; 19 modules audit their changes and publish none. Which changes publish is an open decision (QUAL-35).
