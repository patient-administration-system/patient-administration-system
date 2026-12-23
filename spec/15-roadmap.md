# 15. Roadmap

The order and reasoning are in [`../plan.md`](../plan.md) §6. In short:

1. Make failures visible: CI with one gate, database tests that cannot skip, supply-chain policy.
2. Make it honest to run: licence file, security policy, real API authentication, MFA.
3. Make notifications real and safe: consent and opt-out before carriers; then receipts, cadence, two-way replies.
4. Make it accessible and multilingual: WCAG 2.2 AA, translations (Welsh first).
5. Documents that need people: clinical safety, DPIA, penetration test, usability testing.
6. Improvements that need data: coded outcomes, KPIs, backfill, and only after a fairness audit, a support-only risk score.
7. Make the gate portable: one recipe per CI job, a clean local gate that checks its own clock, and a decision on a second independent CI (QUAL-41 to QUAL-46, `plan.md` §16).

**Position (2026-12-22).** An audit found faults in code that step 1 to 6 had marked as built ([`docs/audits/2026-12-22.md`](../docs/audits/2026-12-22.md)). The 17 high ones (FND-1 to FND-14, FND-73, FND-74 and FND-115) come before a pilot; all were fixed on 2026-12-23. The rest are in the order in [`../plan.md`](../plan.md) §24. The wait for people and contracts is unchanged.

**Position (2026-12-10).** Unchanged in kind since October: the code for every step is built, and what is left is people and contracts. Since then the gate became portable (step 7: `just`, `scripts/ci-local.sh`; a second CI is still a decision, QUAL-44), two outside audits were worked through and retired (PA, AUD), and the newcomer's path was walked and repaired (`docs/tutorials/first-appointment.md`). The list a deploying organisation must work through, with an estimate for each item, is [`governance/path-to-production.md`](../governance/path-to-production.md).

**Position (2026-10-20).** Steps 1 to 4 and the code for step 6 are built. What is left of steps 2, 3 and 5 needs people or contracts: a Clinical Safety Officer, DPIA sign-off, carrier contracts, a penetration test, usability testing, and fluent translation review. The no-show score is built but off; its rollout design is `governance/noshow-evaluation.md`.

