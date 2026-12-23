# Figures

**What this is.** The declarations that [Rust checked arithmetic](rust-checked-arithmetic/index.md) asks for (RCA-DECL-1): for each figure that reaches a person, a bill or another system, what it is, what it may be, and what happens when it cannot be worked out. Written on 2026-12-23 from the code, so it says what the PAS does; from now on the declaration comes first (RCA-DECL-3), and a change to a figure changes its row, the code and a test together.

Rules that hold for every row, so that no row repeats them:

- **A value sent in that is malformed or outside its range is refused** with an error that names the figure and its range, and never the value. It is never moved to the nearest bound, and never replaced by a default (RCA-DECL-6).
- **A value not sent** is an error, unless the row names a default.
- **A result too large for its type** is an error naming the figure, unless the row names a fallback.
- **Unknown is not zero.** A share or a mean of nothing is absent: `null` in JSON, an empty cell in CSV, `no_data` for a tolerance.
- **Rounding** is a half away from zero (`arith::round_to`), once, when the figure is shown.

Settings (`PAS_…`) declare their default and range in one registry, `domain/src/config/env.rs`, and are not repeated here unless they are also a figure someone sees. Limits on the length of a text are in NFR-26.

## Money

| Figure | Unit and type | Valid range | Unknown | Rounding | Fallback | Code |
|---|---|---|---|---|---|---|
| Amount of a charge | Major units of its currency; an exact decimal with an ISO 4217 code | 0 or more, with at most the currency's own decimal places (2 for most, 0, 3 or 4 for some) | Never | None: more places are refused; ending zeros do not count | None | `domain/src/models/mod.rs` `fn parse` |
| Amount of a payment | As above, in the invoice's currency | Above 0, places as above | Never | None | None | `src/billing/mod.rs` `fn post_payment` |
| Total of an invoice, and what is paid on it | As above | The sum of the parts; two currencies are an error | Never | None | None | `domain/src/models/mod.rs` `fn try_add` |
| Invoiced money collected | A share; `f64` | 0 to 1 | Nothing invoiced, or more than one currency in the period | 3 places | 1 when more was paid than invoiced: all of it is collected | `src/tolerance/status.rs` `fn money` |

## Waiting

| Figure | Unit and type | Valid range | Unknown | Rounding | Fallback | Code |
|---|---|---|---|---|---|---|
| Time on a referral-to-treatment clock | Completed weeks; `u32` | 0 or more; an interval that ends before it starts counts as none | Never: a clock with no events has run 0 weeks | Down. A breach is judged on seconds, not on this figure | `u32::MAX` when the seconds do not fit: it is far past every target | `domain/src/models/rtt.rs` `fn compute_active_weeks` |
| Target of a referral-to-treatment wait | Weeks | 1 to 520; default `PAS_RTT_BREACH_WEEKS` (18), kept from the start of the pathway | Never | None | A negative stored value reads as 0 | `domain/src/config/env.rs` `PAS_RTT_BREACH_WEEKS` |
| Target for a suspected condition | Days; `i64` | 1 to 3,650, with its source | No target is set for the condition | None | None | `domain/src/suspicions/profile.rs` `fn target_days` |
| Lateness of a follow-up | Percent of the target interval; `i64` | 0 or more | Never listed without a target | Down, so 49.9% is in the band under 50 | An interval under one day counts as one day | `domain/src/follow_up_delay.rs` `fn delay_percent` |
| Triage target | Minutes; `i64` | 0 to 10,080 | Never; 0 means at once | None | None | `domain/src/triage/targets.rs` `fn from_json` |

## Rates and scores

| Figure | Unit and type | Valid range | Unknown | Rounding | Fallback | Code |
|---|---|---|---|---|---|---|
| A rate in a report or the analytics feed (missed, attended, used, refilled) | A share; `f64` | 0 to 1 | Nothing to take a share of | 3 places | None | `domain/src/analytics/mod.rs` `fn rate` |
| Smallest group shown (*k*) | People or visits; `i64` | `PAS_ANALYTICS_K`: 5 or more, default 10; a caller may raise it, never lower it | Never | None | None | `src/analytics/budget.rs` `fn minimum_k` |
| Probability that a visit is missed | A share; `f64` | 0.01 to 0.95 (FR-132) | The score is off, or was not worked out | 4 places | 0.01 when the sum is not finite, which weights checked when they are read cannot give | `domain/src/noshow/model.rs` `fn compute` |
| Where the top tenth begins, in the fairness audit | A probability; `f64` | 0.01 to 0.95 | Fewer than *k* visits in the period (FR-136) | 3 places | None | `src/noshow/fairness.rs` `top_tenth_cutoff` |
| Slots needed and offered in a week | Slots a week; `f64` | 0 or more, over a look-back of 7 to 366 days | The rate of missed visits, when no visit was counted | 1 place | The demand itself when no rate is known | `domain/src/clinic_templates.rs` `fn required_per_week` |
| Drift from a target | The measure's own unit; `f64` | 0 or more; better than the target is 0 | The measure has no data | 3 places | None | `domain/src/tolerance/model.rs` `fn adverse_drift` |

## Counts, times and places

| Figure | Unit and type | Valid range | Unknown | Rounding | Fallback | Code |
|---|---|---|---|---|---|---|
| Places in a slot | Patients; `i32` | 1 to 50; default 1 | Never | None | None | `src/group_sessions/mod.rs` `MAX_CAPACITY` |
| Length of a slot made from a template | Minutes; `i32` | 5 to 240 | Never | None | None | `src/clinic_templates/mod.rs` `slot_minutes` |
| Hold on a bed | Minutes; `i64` | 1 to 10,080; default `PAS_BED_HOLD_MINUTES`, where 0 is no end | No end is set | None | None | `src/adt/reservations.rs` `fn hold_for` |
| Window of a patient-initiated follow-up | Days | Up to 730, ending after today | Never | None | None | `domain/src/pifu.rs` `MAX_WINDOW_DAYS` |
| Length of a proxy's authority | Days | Up to 1,095, ending after today | Never | None | None | `src/proxy/mod.rs` `MAX_DAYS` |
| Length of a staff absence | Days | Up to 366, ending after it starts | Never | None | None | `domain/src/absences.rs` `MAX_DAYS` |
| Wait before a subscriber is tried again | Seconds; `i64` | 30, doubled for each failure after the first | Never | None | 3,600, which is the longest wait by design | `domain/src/subscriptions.rs` `fn backoff_seconds` |
| Wait before an event is published again | A duration | 5 seconds, doubled for each failure after the first, or what the receiver asks | Never | None | 15 minutes, which is the longest wait by design | `src/streaming/dispatcher.rs` `BACKOFF_CAP` |
| Rows on one page | Rows; `i64` | 1 to 500; the default is each list's own | Never | None | None | `src/paging.rs` `MAX_LIMIT` |

## What is not declared here

Figures that only one screen counts from a list it already shows, those of the load tool, and the fallbacks that are about text and not number (an absent name written blank), which each carry their reason in the code. `tests/rca_decl_figures_test.rs` fails when a figure named above is no longer where its row says. It does not compare the ranges with the code: the tests of each rule do that.
