import type { PageServerLoad } from "./$types";
import { requireAggregatesOnly } from "#lib/server/guard.js";
import { OUTCOME_DIMS, REFILL_DIMS, appointmentOutcomes, refillRates } from "#lib/server/pas.js";
import { fromPas, signedInFetch } from "#lib/server/route.js";
import { requireClinicTimeZone } from "#lib/server/config.js";

const WINDOWS = [7, 30, 90];
const REPORTS = ["outcomes", "refills"] as const;
/** At most this many splits at once: more only withholds more groups. */
const MAX_SPLITS = 3;
const DAY_MS = 86_400_000;

/** A value column: its catalogue key suffix and whether it is a share (shown as a percentage). */
type Column = { key: string; share: boolean };
type Row = { dims: string[]; suppressed: boolean; values: (number | null)[] };

/**
 * The anonymous figures (FR-244): the only page the aggregates-only role has. Everything on it comes from the
 * PAS's suppressed analytics feed, which names nobody and withholds small groups; the PAS holds this person's
 * calls to that feed whatever the page asks for.
 */
export const load: PageServerLoad = async ({ locals, fetch, url }) => {
  requireAggregatesOnly(locals, "/inspector");
  const timeZone = requireClinicTimeZone();
  const report = url.searchParams.get("report") === "refills" ? "refills" : "outcomes";
  const dims: readonly string[] = report === "refills" ? REFILL_DIMS : OUTCOME_DIMS;
  const asked = [...new Set(url.searchParams.getAll("by"))].filter((d) => dims.includes(d)).slice(0, MAX_SPLITS);
  const by = asked.length > 0 ? asked : [report === "refills" ? REFILL_DIMS[0] : OUTCOME_DIMS[0]];
  const askedDays = Number(url.searchParams.get("days"));
  const days = WINDOWS.includes(askedDays) ? askedDays : 30;
  const now = Date.now();
  const to = new Date(now).toISOString();
  const from = new Date(now - days * DAY_MS).toISOString();
  const f = signedInFetch(fetch, locals);
  const pick = (cellDims: [string, string][]) => by.map((d) => cellDims.find(([n]) => n === d)?.[1] ?? "");

  let columns: Column[];
  let rows: Row[];
  // A total that is itself a small group is withheld too (FR-90).
  let summary: { total: number | null; suppressed: number; k: number; overall: number | null };
  if (report === "outcomes") {
    const r = await fromPas(appointmentOutcomes(f, by, from, to));
    columns = [{ key: "count", share: false }];
    rows = r.cells.map((c) => ({ dims: pick(c.dims), suppressed: c.suppressed, values: [c.count] }));
    summary = { total: r.total, suppressed: r.suppressed_cells, k: r.k, overall: null };
  } else {
    const r = await fromPas(refillRates(f, by, from, to));
    columns = [
      { key: "resolved", share: false },
      { key: "refilled", share: false },
      { key: "rate", share: true },
      { key: "early", share: true },
    ];
    rows = r.cells.map((c) => ({
      dims: pick(c.dims),
      suppressed: c.suppressed,
      values: [c.resolved, c.refilled, c.refill_rate, c.early_release_share],
    }));
    summary = { total: r.total_resolved, suppressed: r.suppressed_cells, k: r.k, overall: r.overall_refill_rate };
  }
  return { timeZone, report, reports: REPORTS, dims, by, days, windows: WINDOWS, from, to, columns, rows, summary };
};
