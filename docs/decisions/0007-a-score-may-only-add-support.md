# 7. A score may only add support

**Status.** In force, and tested (NFR-11).

**Decision.** No score, rank or prediction may reduce what a patient is offered. It may not reorder or withhold a slot, overbook a clinic, or delay or stop a contact. The optional no-show score exists only to add a phone call. It is off until a switch is set **and** named people have approved a fairness review and a clinical-safety review; each clinic starts in shadow; staff see a band with reasons, not a percentage, until it is calibrated; age is not an input by default.

**Why.**

- The research behind the project cites evidence that no-show models combined with overbooking made one group of patients wait longer, and warns that steering "unreliable" slots to deprived patients creates a loop that confirms itself ([`plan.md`](../../plan.md) §3, "The equity guardrail"). Overbooking is rejected outright.
- Repeated non-attendance can be a warning sign about a person's circumstances, not waste. So a miss triggers contact, never discharge.
- A rule kept only by good intentions is lost in the first refactoring. This one is a test.

**What follows.** `tests/cap10_support_test.rs` fails on any database column whose name suggests a score or a penalty (`score`, `rank`, `penal`, `suppress`, `overbook`, `withhold`, `risk` and others); the one exception, `noshow_assessments.probability`, has a written reason. A new feature that wants to use a prediction to save a clinic's time has to find a way that adds support instead.

**Not decided.** Whether the score is a medical device, and who the named reviewers are (open question 10).
