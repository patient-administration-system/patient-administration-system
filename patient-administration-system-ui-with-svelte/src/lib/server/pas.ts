// The BFF's client for the PAS REST API. The bearer token lives here, on the
// server; the browser only ever talks to this app's own routes.

import type { components, paths } from "./api-types";
import { PAS_API_URL, serviceToken } from "./config";

// The shapes below come from the API contract (`spec/openapi.json`) through `api-types.ts`, which
// `pnpm run types` regenerates; changing a Rust response field breaks `pnpm run check`.
type Schemas = components["schemas"];

/** The JSON body that method `M` of `P` takes, as the contract declares it: a misspelt or missing field fails
 * `pnpm run check`. */
type RequestBody<P extends keyof paths, M extends keyof paths[P]> = paths[P][M] extends {
  requestBody?: { content: { "application/json": infer B } };
}
  ? B
  : never;

export type FetchFn = typeof fetch;

export class PasError extends Error {
  constructor(
    public readonly status: number,
    message: string,
  ) {
    super(message);
    this.name = "PasError";
  }
}

/** `{ success, data, error }` envelope the PAS wraps every response in. */
interface Envelope<T> {
  success?: boolean;
  data?: T;
  /** On a list: what it says about itself (NFR-23). */
  meta?: Schemas["PageMeta"];
  /** Set on a refusal or failure, which the PAS answers as an RFC 9457 problem. */
  code?: string;
  detail?: string;
}

/** A path segment that is part of a route ("reply-links", "confirm", "v2") rather than a value (an id, a token). */
const ROUTE_WORD = /^[a-z][a-z-]{0,30}[a-z0-9]?$/;
/** A problem's machine-readable code, or a request id, of a shape that cannot carry anything else. */
const CODE = /^[A-Za-z_]{1,40}$/;
const REQUEST = /^[A-Za-z0-9._-]{1,128}$/;

/** The route of a call with every value replaced by `{id}` and the query dropped: `/api/reply-links/{id}/confirm`. */
export function routeOf(path: string): string {
  return (path.split("?")[0] ?? "")
    .split("/")
    .map((s, i, all) => {
      // An identity-proofing subject is a sign-in name, which can look like a route word.
      const subject = all[i - 1] === "identity-proofings";
      return s === "" || (ROUTE_WORD.test(s) && !subject) ? s : "{id}";
    })
    .join("/");
}

/** The server log's line for a refused call: nothing the API or the caller wrote, apart from allow-listed shapes. */
export function failureLine(
  method: string,
  path: string,
  status: number,
  code: string | undefined,
  requestId: string | null,
): string {
  const parts = [`${method} ${routeOf(path)} answered ${status}`];
  if (code && CODE.test(code)) parts.push(`code=${code}`);
  if (requestId && REQUEST.test(requestId)) parts.push(`request=${requestId}`);
  return parts.join(" ");
}

export async function pas<T>(
  fetchFn: FetchFn,
  path: string,
  init: { method?: string; body?: unknown; ifMatch?: string } = {},
): Promise<T> {
  return (await pasBody<T>(fetchFn, path, init)).data;
}

async function pasBody<T>(
  fetchFn: FetchFn,
  path: string,
  init: { method?: string; body?: unknown; ifMatch?: string } = {},
): Promise<{ data: T; meta?: Schemas["PageMeta"] }> {
  const headers: Record<string, string> = { accept: "application/json" };
  const token = serviceToken();
  if (token) headers.authorization = `Bearer ${token}`;
  if (init.body !== undefined) headers["content-type"] = "application/json";
  if (init.ifMatch) headers["if-match"] = init.ifMatch;
  let res: Response;
  try {
    res = await fetchFn(`${PAS_API_URL}${path}`, {
      method: init.method ?? "GET",
      headers,
      body: init.body === undefined ? undefined : JSON.stringify(init.body),
    });
  } catch {
    throw new PasError(502, "the PAS API could not be reached");
  }
  const text = await res.text();
  let env: Envelope<T> = {};
  try {
    env = text ? (JSON.parse(text) as Envelope<T>) : {};
  } catch {
    /* not JSON: fall through to the status check */
  }
  if (!res.ok) {
    // What the PAS said goes neither into the page nor into this log (audit PA-02): its words can carry a
    // patient's data, and the path can carry a reply token or an id. The log has the method, the route with its
    // values replaced, the status, the problem's machine code and the request id; the API's own log, found by
    // that id, holds the rest. The page shows its own translated text for the status.
    console.error(
      `[pas] ${failureLine(init.method ?? "GET", path, res.status, env.code, res.headers.get("x-request-id"))}`,
    );
    throw new PasError(res.status, `the PAS API answered ${res.status}`);
  }
  return { data: (env.data ?? (env as unknown)) as T, meta: env.meta };
}

/** A list endpoint: anything but an array is a broken answer (502), not something for a page to trip over. */
export async function pasArray<T>(
  fetchFn: FetchFn,
  path: string,
  init: { method?: string; body?: unknown } = {},
): Promise<T[]> {
  const data = await pas<unknown>(fetchFn, path, init);
  if (!Array.isArray(data)) throw new PasError(502, "the PAS API answered with an unexpected shape");
  return data as T[];
}

/** A record endpoint: a body without what the page reads is a broken answer (502), not a render error (FND-244). */
async function pasRecord<T>(fetchFn: FetchFn, path: string, whole: (data: T) => boolean): Promise<T> {
  const data = await pas<T | null>(fetchFn, path);
  if (!data || !whole(data)) throw new PasError(502, "the PAS API answered with an unexpected shape");
  return data;
}

/** Where a list was cut: the limit that applied when more rows exist, or `null` when it is whole. */
function cutAt(meta: Schemas["PageMeta"] | undefined): number | null {
  return meta?.truncated ? meta.limit : null;
}

/** The signed cursor of the next page, read from `meta.next` (the path and query the API gives), or `null`. */
export function nextCursor(meta: Schemas["PageMeta"] | undefined): string | null {
  if (!meta?.truncated || !meta.next) return null;
  try {
    return new URL(meta.next, "http://pas.invalid").searchParams.get("cursor");
  } catch {
    return null;
  }
}

/** A cursor as the API writes one: base64url, and short. Anything else is not forwarded. */
export function isCursor(value: string | null): value is string {
  return value !== null && /^[A-Za-z0-9_-]{1,256}$/.test(value);
}

/** `path` asking for the page that `cursor` starts, when there is one. */
export function withCursor(path: string, cursor: string | null | undefined): string {
  if (!isCursor(cursor ?? null)) return path;
  return `${path}${path.includes("?") ? "&" : "?"}cursor=${encodeURIComponent(cursor as string)}`;
}

/** A paged list: whether it was cut, so that a page can say so (NFR-23), and the cursor to the next page. */
export interface Page<T> {
  rows: T[];
  cutAt: number | null;
  next: string | null;
}

export async function pasPage<T>(fetchFn: FetchFn, path: string, cursor?: string | null): Promise<Page<T>> {
  const { data, meta } = await pasBody<unknown>(fetchFn, withCursor(path, cursor));
  if (!Array.isArray(data)) throw new PasError(502, "the PAS API answered with an unexpected shape");
  return { rows: data as T[], cutAt: cutAt(meta), next: nextCursor(meta) };
}

/** Read every page of a bounded list. A repeated cursor is a broken API answer, not a partial calendar. */
export async function pasAllPages<T>(fetchFn: FetchFn, path: string): Promise<T[]> {
  const rows: T[] = [];
  const seen = new Set<string>();
  let cursor: string | null = null;
  do {
    const page: Page<T> = await pasPage<T>(fetchFn, path, cursor);
    rows.push(...page.rows);
    if (page.cutAt !== null && page.next === null) {
      throw new PasError(502, "the PAS API cut a page without a next cursor");
    }
    cursor = page.next;
    if (cursor !== null && seen.has(cursor)) {
      throw new PasError(502, "the PAS API repeated a page cursor");
    }
    if (cursor !== null) seen.add(cursor);
  } while (cursor !== null);
  return rows;
}

export type Appointment = Schemas["Appointment"];

/**
 * One page of a patient's appointments (PA-14): `upcoming` (soonest first) or `past` (most recent first), and the
 * cursor to the next page. Upcoming visits are read on their own, so a long history cannot hide them.
 */
export const patientAppointments = (f: FetchFn, personId: string, when: "upcoming" | "past", cursor?: string | null) =>
  pasPage<Appointment>(f, `/api/patients/${encodeURIComponent(personId)}/appointments?when=${when}`, cursor);

export const appointmentsBetween = (f: FetchFn, from: string, to: string) =>
  pasAllPages<Appointment>(
    f,
    `/api/appointments?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}&limit=500`,
  );

export type LetterTemplate = Schemas["LetterTemplate"];

export const letterTemplates = (f: FetchFn) => pasArray<LetterTemplate>(f, "/api/letter-templates");

export const updateLetterTemplate = (f: FetchFn, t: LetterTemplate, ifMatch?: string) => {
  const version = ifMatch ?? t.updated_at;
  return pas<LetterTemplate>(f, `/api/letter-templates/${encodeURIComponent(t.id)}`, {
    method: "PUT",
    body: t satisfies RequestBody<"/api/letter-templates/{id}", "put">,
    ifMatch: version ? `"${version.replace(/^W\/|^"|"$/g, "")}"` : undefined,
  });
};

export type MessagingPause = Schemas["MessagingPauseState"];

/** FR-248: whether every outgoing message to patients is paused, and since when, by whom and why. */
export const messagingPause = (f: FetchFn) =>
  // Without `paused` the page would say that messages are going out.
  pasRecord<MessagingPause>(f, "/api/admin/messaging/pause", (d) => typeof d.paused === "boolean");

export const pauseMessaging = (f: FetchFn, reason: string) =>
  pas<MessagingPause>(f, "/api/admin/messaging/pause", {
    method: "PUT",
    body: { reason } satisfies RequestBody<"/api/admin/messaging/pause", "put">,
  });

export const resumeMessaging = (f: FetchFn) =>
  pas<MessagingPause>(f, "/api/admin/messaging/pause", { method: "DELETE" });

export type WaitlistEntry = Schemas["WaitlistEntry"];

export const waitlist = (f: FetchFn) => pasArray<WaitlistEntry>(f, "/api/waitlist");

export type PortalMessage = Schemas["GeneratedLetter"];

/** One page of the messages in a patient's secure portal inbox, newest first, and the cursor to older ones (PA-14). */
export const portalMessages = (f: FetchFn, personId: string, cursor?: string | null) =>
  pasPage<PortalMessage>(f, `/api/patients/${encodeURIComponent(personId)}/letters?channel=portal`, cursor);

// ---- No-show probability (CAP-12): support only, and off until people approve it --------------

export type NoShowFactor = Schemas["StaffFactor"];

export type NoShowItem = Schemas["Shown"];

/** The stored assessments for these appointments. `active` is false while the score is switched off. */
export const noshowFor = (f: FetchFn, ids: string[]) =>
  pas<Schemas["ShownAssessments"]>(f, `/api/noshow/for-appointments?ids=${ids.map(encodeURIComponent).join(",")}`);

// ---- Reasonable adjustments (NEW-6): shown to staff beside an appointment ---------------------

export type AppointmentAdjustments = Schemas["AppointmentAdjustments"];

/** The live adjustments of each appointment's patient; only appointments whose patient has any are listed. */
export const adjustmentsFor = (f: FetchFn, ids: string[]) =>
  pasArray<AppointmentAdjustments>(
    f,
    `/api/reasonable-adjustments/for-appointments?ids=${ids.map(encodeURIComponent).join(",")}`,
  );

// ---- History (CAP-6) and long waits (CAP-8) ---------------------------------------------------

export type HistoryRow = Schemas["HistoryRow"];

/** What happened to one appointment, oldest first. */
export const appointmentHistory = (f: FetchFn, id: string) =>
  pasArray<HistoryRow>(f, `/api/appointments/${encodeURIComponent(id)}/history`);

/** Messages sent to one patient and texts received from them, newest first (never the text of a message). */
export const contactLog = (f: FetchFn, id: string, cursor?: string | null) =>
  pasPage<HistoryRow>(f, `/api/patients/${encodeURIComponent(id)}/contact-log`, cursor);

export type DueCheck = Schemas["DueCheck"];

/** Long waiters nobody has asked recently whether they still need this, longest first. */
export const dueChecks = (f: FetchFn, cursor?: string | null) =>
  pasPage<DueCheck>(f, "/api/pathways/due-check", cursor);

/** A person asks a patient whether they still need this. Nothing is removed. */
export const askStillNeeded = (f: FetchFn, pathwayId: string, askedBy: string) =>
  pas<Schemas["Asked"]>(f, `/api/pathways/${encodeURIComponent(pathwayId)}/still-needed-checks`, {
    method: "POST",
    body: { asked_by: askedBy } satisfies RequestBody<"/api/pathways/{id}/still-needed-checks", "post">,
  });

// ---- Tolerances (red / amber / green) --------------------------------------------------------

export type Rag = Schemas["Rag"];

export type ToleranceReading = Schemas["Reading"];

export type ToleranceStatus = Schemas["ToleranceStatus"];

/** A measure that went past its red limit. Open until the measure is no longer red. */
export type ToleranceAlert = Schemas["Alert"];

export const toleranceAlerts = (f: FetchFn, cursor?: string | null) =>
  pasPage<ToleranceAlert>(f, "/api/tolerance-alerts?open=true", cursor);

/** A named person says they are looking at an open alert. */
export const acknowledgeToleranceAlert = (f: FetchFn, id: string, by: string) =>
  pas<null>(f, `/api/tolerance-alerts/${encodeURIComponent(id)}/acknowledge`, {
    method: "POST",
    body: { acknowledged_by: by } satisfies RequestBody<"/api/tolerance-alerts/{id}/acknowledge", "post">,
  });

/** Each measure against its target and tolerances, and the worst tier overall. */
export async function toleranceStatus(f: FetchFn, days: number): Promise<ToleranceStatus & { cutAt: number | null }> {
  const { data, meta } = await pasBody<Partial<ToleranceStatus> | null>(
    f,
    `/api/tolerances/status?days=${encodeURIComponent(String(days))}`,
  );
  // The page reads the three lists; a body without them is a broken answer (502), not a render error.
  if (!data || ![data.readings, data.by_service, data.by_ward].every(Array.isArray)) {
    throw new PasError(502, "the PAS API answered with an unexpected shape");
  }
  return { ...(data as ToleranceStatus), cutAt: cutAt(meta) };
}

// ---- Anonymous figures (CAP-11, FR-244) ----------------------------------------------------------------

/** What the appointment-outcomes feed may be split by, the first being the default. */
export const OUTCOME_DIMS = [
  "outcome",
  "specialty",
  "age_band",
  "deprivation_quintile",
  "language",
  "time_of_day",
  "notice",
] as const;
/** What the refill-rates feed may be split by, the first being the default. */
export const REFILL_DIMS = [
  "notice_band",
  "release_class",
  "specialty",
  "age_band",
  "deprivation_quintile",
  "language",
] as const;
export type OutcomesReport = NonNullable<Schemas["ApiResponse_analytics.Report"]["data"]>;
export type RefillReport = NonNullable<Schemas["ApiResponse_analytics.RefillReport"]["data"]>;

const aggregateQuery = (by: readonly string[], from: string, to: string) =>
  `group_by=${encodeURIComponent(by.join(","))}&from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`;

async function aggregate<T extends { cells: unknown }>(f: FetchFn, path: string): Promise<T> {
  const data = await pas<T | null>(f, path);
  // A body without its cells is a broken answer (502), not a render error.
  if (!data || !Array.isArray(data.cells)) throw new PasError(502, "the PAS API answered with an unexpected shape");
  return data;
}

/** Appointment counts by the chosen splits; small groups withheld by the PAS. */
export const appointmentOutcomes = (f: FetchFn, by: readonly string[], from: string, to: string) =>
  aggregate<OutcomesReport>(f, `/api/analytics/appointment-outcomes?${aggregateQuery(by, from, to)}`);

/** How often released appointments were refilled, by the chosen splits; small groups withheld by the PAS. */
export const refillRates = (f: FetchFn, by: readonly string[], from: string, to: string) =>
  aggregate<RefillReport>(f, `/api/analytics/refill-rates?${aggregateQuery(by, from, to)}`);

// ---- Identity proofing (DTAC-9) --------------------------------------------------------------

/** Has staff recorded checking that this sign-in account is this patient? Only a clear yes is a yes. */
export const identityProofed = async (f: FetchFn, subject: string, personId: string): Promise<boolean> =>
  (
    await pas<Schemas["Proofed"]>(
      f,
      `/api/identity-proofings/${encodeURIComponent(subject)}/check?person_id=${encodeURIComponent(personId)}`,
    )
  ).proofed === true;

// ---- Reply links (CAP-13) --------------------------------------------------------------------

export type ReplyLinkInfo = Schemas["LinkInfo"];

/** One alternative time offered after Reschedule (CAP-5). */
export type ReplyLinkOption = Schemas["LinkOption"];

export type ReplyLinkStatus = Schemas["LinkStatus"];

/** Read-only: what the link page may show. Opening a link never acts. */
export const replyLinkInfo = (f: FetchFn, token: string) =>
  pasRecord<ReplyLinkInfo>(f, `/api/reply-links/${encodeURIComponent(token)}`, (d) => typeof d.state === "string");

/** A deliberate tap. The first `cancel` answers `needs_confirmation`; send it again with `confirmed`. */
export const replyLinkAct = (
  f: FetchFn,
  token: string,
  action: string,
  confirmed = false,
  barrierCode?: Schemas["BarrierCode"],
) =>
  pas<Schemas["LinkOutcome"]>(f, `/api/reply-links/${encodeURIComponent(token)}/${encodeURIComponent(action)}`, {
    method: "POST",
    body: (barrierCode ? { confirmed, barrier_code: barrierCode } : { confirmed }) satisfies RequestBody<
      "/api/reply-links/{token}/{action}",
      "post"
    >,
  });

/** The patient chose one of the times offered. Uses the link up; if the move is refused it is given back. */
export const replyLinkRebook = (f: FetchFn, token: string, slotId: string) =>
  pas<Schemas["LinkOutcome"]>(f, `/api/reply-links/${encodeURIComponent(token)}/rebook`, {
    method: "POST",
    body: { slot_id: slotId } satisfies RequestBody<"/api/reply-links/{token}/rebook", "post">,
  });

// ---- Backfill offers (PILOT-8) ---------------------------------------------------------------

export type OfferLinkInfo = Schemas["OfferInfo"];

/** Read-only: what the offer page may show. Opening a link never acts. */
export const offerLinkInfo = (f: FetchFn, token: string) =>
  pasRecord<OfferLinkInfo>(f, `/api/offer-links/${encodeURIComponent(token)}`, (d) => typeof d.state === "string");

/** A deliberate tap: `accept` books the slot, `decline` offers it to the next person. */
export const offerLinkAct = (f: FetchFn, token: string, action: "accept" | "decline") =>
  pas<Schemas["OfferOutcome"]>(f, `/api/offer-links/${encodeURIComponent(token)}/${action}`, {
    method: "POST",
    body: {},
  });

// ---- Suspected conditions, patient enquiry and the ward overview (WPAS-1, WPAS-3, WPAS-4) ----

export type Suspicion = Schemas["Suspicion"];
export type SuspicionProfile = Schemas["ActiveProfile"];

/** The active profile: which conditions are tracked, with their subtypes and targets (WPAS-8). */
export const suspicionProfile = (f: FetchFn) =>
  pasRecord<SuspicionProfile>(f, "/api/suspicion-profile", (d) => Array.isArray(d.conditions));

/** Open suspected conditions, longest wait first, optionally of one condition of the active profile. */
export const openSuspicions = (f: FetchFn, condition: string | null, cursor?: string | null) =>
  pasPage<Suspicion>(
    f,
    condition ? `/api/suspicions?condition=${encodeURIComponent(condition)}` : "/api/suspicions",
    cursor,
  );

export type NotBooked = Schemas["NotBooked"];

/** Upcoming appointments whose ride nobody booked (PA-01), soonest first: staff arrange each by hand. */
export const transportNotBooked = (f: FetchFn, cursor?: string | null) =>
  pasPage<NotBooked>(f, "/api/transport/not-booked", cursor);

export type Enquiry = Schemas["Enquiry"];

/** Everything the PAS holds for one person. The PAS audits the read. */
export const patientEnquiry = (f: FetchFn, personId: string) =>
  pasRecord<Enquiry>(f, `/api/patients/${encodeURIComponent(personId)}/enquiry`, (d) =>
    [
      d.suspected_conditions,
      d.appointments,
      d.referrals,
      d.waitlist_entries,
      d.rtt_pathways,
      d.admissions,
      d.letters,
    ].every(Array.isArray),
  );

export type WardOverview = Schemas["WardOverview"];

/** Every bed of a ward and who is in it. */
export const wardOverview = (f: FetchFn, wardId: string) =>
  pasRecord<WardOverview>(
    f,
    `/api/wards/${encodeURIComponent(wardId)}/overview`,
    (d) => Array.isArray(d.beds) && typeof d.occupancy?.occupied === "number",
  );

export type Facility = Schemas["Facility"];
export type Ward = Schemas["Ward"];

/** The active facilities, each with its wards, for choosing a ward to look at. */
export async function facilitiesWithWards(f: FetchFn): Promise<{ facility: Facility; wards: Ward[] }[]> {
  const facilities = await pasArray<Facility>(f, "/api/facilities");
  return Promise.all(
    facilities.map(async (facility) => ({
      facility,
      wards: (await pasArray<Ward>(f, `/api/facilities/${encodeURIComponent(facility.id)}/wards`)).filter(
        (w) => w.active,
      ),
    })),
  );
}

/** An item of the staff work queue (TSC-1): one open call, follow-up, validation, needs review or alert. */
export type WorkItem = Schemas["WorkItem"];

/** The signed-in person's items past due, and those due by the end of the working day. */
export type WorkReminders = Schemas["Reminders"];

/** The queues, in the order the page lists them. */
export const WORK_QUEUES = ["booking", "validation", "communication", "operations"] as const;
export type WorkQueue = (typeof WORK_QUEUES)[number];

/** What a work list asks for: one queue or all, mine, nobody's, overdue. */
export interface WorkFilter {
  queue?: WorkQueue | null;
  owner?: "me" | "none" | null;
  overdue?: boolean;
}

export function workItems(f: FetchFn, filter: WorkFilter, cursor?: string | null) {
  const q = new URLSearchParams();
  if (filter.queue) q.set("queue", filter.queue);
  if (filter.owner) q.set("owner", filter.owner);
  if (filter.overdue) q.set("overdue", "true");
  const qs = q.toString();
  return pasPage<WorkItem>(f, `/api/work-items${qs ? `?${qs}` : ""}`, cursor);
}

export const workReminders = (f: FetchFn) =>
  pasRecord<WorkReminders>(f, "/api/work-items/reminders", (d) => [d.overdue, d.due_today].every(Array.isArray));

/** The signed-in person takes an item; the PAS refuses one someone else has. */
export const claimWork = (f: FetchFn, id: string) =>
  pas<WorkItem>(f, `/api/work-items/${encodeURIComponent(id)}/claim`, { method: "POST" });

/** The signed-in person gives an item back to its queue. */
export const releaseWork = (f: FetchFn, id: string) =>
  pas<WorkItem>(f, `/api/work-items/${encodeURIComponent(id)}/release`, { method: "POST" });

/** A saved view of the work queue (TSC-7): a named filter, the person's own or shared with one of their roles. */
export type WorkView = Schemas["WorkView"];

/** The views the signed-in person may use: their own and those shared with a role of theirs. */
export const workViews = (f: FetchFn) => pasArray<WorkView>(f, "/api/work-views");

/** The items of a saved view, as the signed-in person sees them. */
export const workViewItems = (f: FetchFn, id: string, cursor?: string | null) =>
  pasPage<WorkItem>(f, `/api/work-views/${encodeURIComponent(id)}/items`, cursor);

/** Save the filter that is shown under a name of the signed-in person's. */
export const saveWorkView = (f: FetchFn, name: string, filter: WorkFilter) =>
  pas<WorkView>(f, "/api/work-views", {
    method: "POST",
    body: { name, queue: filter.queue ?? null, owner: filter.owner ?? null, overdue: !!filter.overdue },
  });

/** Share a view the signed-in person saved with a role, or stop sharing it (`null`). */
export const shareWorkView = (f: FetchFn, id: string, role: string | null) =>
  pas<WorkView>(f, `/api/work-views/${encodeURIComponent(id)}/share`, { method: "PUT", body: { role } });

/** Delete a view the signed-in person saved. */
export const deleteWorkView = (f: FetchFn, id: string) =>
  pas<unknown>(f, `/api/work-views/${encodeURIComponent(id)}`, { method: "DELETE" });

/** The signed-in person takes the next open item of a queue: most urgent, soonest due, oldest. */
export const takeNextWork = (f: FetchFn, queue: WorkQueue) =>
  pas<WorkItem>(f, `/api/work-queues/${encodeURIComponent(queue)}/next`, { method: "POST" });
