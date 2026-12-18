# Differencing across analytics queries (CAP-11): what is and is not prevented

Each answer from the analytics feed hides cells under k (10, never below 5), and hides more cells until no small one, and no group of hidden ones that together are under k, can be read off a total by subtraction (FR-90, SEC-12). A total that is itself under k is withheld. The totals protected are the answer's own grand total and the row, column and higher totals the same caller would get by asking the same question with fewer dimensions.

Before 2026-12-18 only a single hidden cell was paired with another, and the total was always published. So a report with one cell of 3 gave the 3 as its total, and asking by two dimensions and then by one gave a hidden cell by subtraction.

**Not prevented:** someone who may ask many differently shaped questions can subtract one answer from another. A window that differs by a week, a larger k, or a split by a different dimension can recover a cell that was hidden, and so can solving several totals together. No rule on one answer fixes that for a free-form feed.

## What the PAS does about it

- **Bounded:** each caller has a daily query budget (`PAS_ANALYTICS_QUERY_BUDGET`, default 100). After that the feed refuses until their oldest query is 24 hours old. The count and the charge are made under a lock for that caller, so queries sent at the same moment, to one server or several, cannot overspend it.
- **Visible:** every query is recorded in the audit log (`analytics_query`) with its shape (dimensions, window, k), so unusual probing, such as the same report with the window shifted day by day, can be seen and asked about.

## What only people can do

- Give the feed only to those who need it, and say in the data-sharing terms that **re-identifying or reconstructing small cells is prohibited** and will be investigated.
- Prefer a **fixed publication** (a monthly report with agreed splits, produced once and shared) to open access, where it meets the need. Fixed outputs can be checked as a set.
- Review the audit-log query shapes now and then, and lower the budget for those who do not need much.

If these terms cannot be agreed, treat the feed as internal only.
