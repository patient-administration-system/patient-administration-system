// Pure mappings from PAS API shapes to the Lily components' inputs. No DOM,
// no Svelte, no clock, so they are unit-tested.

import type { CalendarEvent } from "@lilydesignsystem/svelte-calendar";
import type { GanttTask } from "@lilydesignsystem/svelte-gantt-chart";
import type { KanbanCard, KanbanColumn } from "@lilydesignsystem/svelte-kanban-board";

export interface AppointmentLike {
  id: string;
  person_id: string;
  start_datetime: string;
  end_datetime: string;
  status: string;
  reason?: string | null;
}

/** The wall-clock parts of an instant in a time zone (an IANA name such as `Europe/London`). */
function wallClock(iso: string, zone: string): Record<string, string> {
  const f = new Intl.DateTimeFormat("en-GB", {
    timeZone: zone,
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
  });
  return Object.fromEntries(f.formatToParts(new Date(iso)).map((p) => [p.type, p.value]));
}

/**
 * `YYYY-MM-DD` of an instant on the clock of `zone`. The PAS stores UTC; a patient and a reminder read the
 * clinic's clock (`PAS_TIMEZONE`), so pages pass the clinic zone and every surface shows the same day (PA-13).
 */
export const dayOf = (iso: string, zone = "UTC"): string => {
  const p = wallClock(iso, zone);
  return `${p.year}-${p.month}-${p.day}`;
};

/** `HH:MM` (24-hour) of an instant on the clock of `zone`. */
export const timeOf = (iso: string, zone = "UTC"): string => {
  const p = wallClock(iso, zone);
  return `${p.hour}:${p.minute}`;
};

/** Today's `YYYY-MM-DD` on the clock of `zone` at the instant `now` (milliseconds). */
export const todayIn = (zone: string, now: number): string => dayOf(new Date(now).toISOString(), zone);

/** The instant at which the civil date `day` (`YYYY-MM-DD`) begins in `zone`: local midnight, as a `Date`. */
export function startOfCivilDayIn(zone: string, day: string): Date {
  const asUtc = Date.parse(`${day}T00:00:00Z`);
  // The zone's offset at that moment: its wall clock read back as if it were UTC, less the instant.
  const offset = (at: number) => {
    const p = wallClock(new Date(at).toISOString(), zone);
    return Date.parse(`${p.year}-${p.month}-${p.day}T${p.hour}:${p.minute}:00Z`) - at;
  };
  const first = asUtc - offset(asUtc);
  // Once more, in case midnight falls on the other side of a clock change from the first guess.
  return new Date(asUtc - offset(first));
}

/** The instant at which today (on the clock of `zone`, at `now`) began: local midnight, as a `Date`. */
export const startOfDayIn = (zone: string, now: number): Date => startOfCivilDayIn(zone, todayIn(zone, now));

/**
 * An instant as a person reads it, in their language and on the clock of `zone` (the clinic's): a date, with the time
 * unless `date` is asked for alone. Pages use this, or name a `timeZone` themselves: without one the text would follow
 * the server's clock and then the browser's (FND-39; the lint refuses it).
 */
export const shownIn = (zone: string, locale: string, iso: string, parts: "date" | "dateTime" = "dateTime"): string =>
  new Intl.DateTimeFormat(locale, {
    dateStyle: "medium",
    ...(parts === "dateTime" ? { timeStyle: "short" as const } : {}),
    timeZone: zone,
  }).format(new Date(iso));

/** An IANA time zone name the runtime knows, or `null`. */
export function knownZone(zone: string | undefined): string | null {
  const z = (zone ?? "").trim();
  if (!z) return null;
  try {
    new Intl.DateTimeFormat("en", { timeZone: z });
    return z;
  } catch {
    return null;
  }
}

const DAY_MS = 86_400_000;

/** The civil date `n` days after `day` (`YYYY-MM-DD`). */
const addDays = (day: string, n: number): string =>
  // eslint-disable-next-line no-restricted-syntax -- a civil date, not an instant
  new Date(Date.parse(`${day}T00:00:00Z`) + n * DAY_MS).toISOString().slice(0, 10);

/** How many civil days the staff schedule covers (FR-10). */
const SCHEDULE_DAYS = 28;

/** The staff schedule's window: from the clinic's midnight today, for four weeks on the clinic's calendar. */
export function scheduleWindow(zone: string, now: number): { today: string; from: string; to: string } {
  const today = todayIn(zone, now);
  return {
    today,
    from: startOfCivilDayIn(zone, today).toISOString(),
    to: startOfCivilDayIn(zone, addDays(today, SCHEDULE_DAYS)).toISOString(),
  };
}

/** Translates a catalogue key; `t` from `i18n.svelte.ts`, or a stand-in in tests. */
export type Translate = (key: string, values?: Record<string, string | number>) => string;

/** Catalogue key for an appointment status. */
export const statusKey = (s: string): string => `status.${s}`;

/** The no-show support flag for one appointment, as the PAS sends it (CAP-12). */
export interface NoShowLike {
  appointment_id: string;
  /** Absent until the weights are calibrated on real outcomes: staff then see the band and reasons only. */
  probability_percent?: number;
  band: "low" | "medium" | "high";
  factors: { name: string; effect_points?: number }[];
  sample_size: number;
}

/** A shape and a word for each band, so the flag never depends on colour alone (WCAG 1.4.1). */
const BAND_MARK = { low: "●", medium: "◆", high: "▲" } as const;

/**
 * The flag and the reasons for it, in words: `▲ High. Based on 4 past visits. Past visits; Lead time`; the percentage and point sizes appear only once calibrated.
 * It is support for the front desk; nothing here changes the appointment.
 */
export function noshowText(n: NoShowLike, t: Translate): string {
  const why = n.factors
    .filter((f) => (f.effect_points === undefined || Math.abs(f.effect_points) >= 0.05) && f.name !== "base_rate")
    .map((f) =>
      // The point sizes are as uncalibrated as the percentage, so they travel with it: no number, no sizes.
      n.probability_percent === undefined || f.effect_points === undefined
        ? t(`noshow.factor.${f.name}`)
        : `${t(`noshow.factor.${f.name}`)} ${f.effect_points > 0 ? "+" : ""}${t("noshow.points", { points: f.effect_points })}`,
    );
  const head = `${BAND_MARK[n.band]} ${t(`noshow.band.${n.band}`)}`;
  return [
    n.probability_percent === undefined ? `${head}.` : `${head}, ${n.probability_percent}%.`,
    t("noshow.sample", { n: n.sample_size }) + ".",
    why.join("; "),
  ]
    .filter(Boolean)
    .join(" ");
}

/** The reasonable adjustments (NEW-6) of one appointment's patient, as the PAS sends them. */
export interface AdjustmentsLike {
  appointment_id: string;
  adjustments: { code: string }[];
}

/** The adjustments as words, for the front desk: `Large print; Step-free access`. Names come from the catalogue, never from the API. */
export function adjustmentsText(a: AdjustmentsLike, t: Translate): string {
  return a.adjustments.map((x) => t(`adjustment.${x.code}`)).join("; ");
}

/**
 * What a visit is called on the schedule and the calendar: its time and reason, and its status in words unless it is
 * simply booked, so that a cancelled or missed visit is never taken for one to prepare for (FND-36).
 */
function visitLabel(a: AppointmentLike, t: Translate, zone: string): string {
  const label = `${timeOf(a.start_datetime, zone)} ${a.reason?.trim() || t("appointments.generic")}`;
  return a.status === "booked" ? label : `${label} – ${t(statusKey(a.status))}`;
}

export function appointmentEvents(
  rows: AppointmentLike[],
  t: Translate,
  noshow: NoShowLike[] = [],
  adjustments: AdjustmentsLike[] = [],
  zone = "UTC",
): CalendarEvent[] {
  const flags = new Map(noshow.map((n) => [n.appointment_id, n]));
  const needs = new Map(adjustments.map((a) => [a.appointment_id, a]));
  return rows.map((a) => {
    const flag = flags.get(a.id);
    return {
      id: a.id,
      date: dayOf(a.start_datetime, zone),
      title: visitLabel(a, t, zone),
      done: a.status === "fulfilled",
      values: {
        time: `${timeOf(a.start_datetime, zone)}–${timeOf(a.end_datetime, zone)}`,
        status: t(statusKey(a.status)),
        ...(flag ? { support: noshowText(flag, t) } : {}),
        ...(needs.has(a.id) ? { adjustments: adjustmentsText(needs.get(a.id)!, t) } : {}),
      },
    };
  });
}

/** One parent task per day, with each appointment as a one-day milestone beneath it. */
export function appointmentGantt(rows: AppointmentLike[], t: Translate, zone = "UTC"): GanttTask[] {
  const days = [...new Set(rows.map((a) => dayOf(a.start_datetime, zone)))].sort();
  const tasks: GanttTask[] = days.map((d) => ({ id: `day:${d}`, label: d, start: d, end: d }));
  for (const a of [...rows].sort((x, y) => x.start_datetime.localeCompare(y.start_datetime))) {
    const d = dayOf(a.start_datetime, zone);
    tasks.push({
      id: a.id,
      label: visitLabel(a, t, zone),
      start: d,
      end: d,
      parentId: `day:${d}`,
      percentComplete: a.status === "fulfilled" ? 100 : 0,
    });
  }
  return tasks;
}

/** The inclusive `{start,end}` day range that covers the rows, padded to at least the schedule's four weeks. */
export function ganttRange(rows: AppointmentLike[], today: string, zone = "UTC"): { start: string; end: string } {
  const days = rows.map((a) => dayOf(a.start_datetime, zone)).sort();
  const start = days[0] && days[0] < today ? days[0] : today;
  const last = days[days.length - 1] ?? today;
  const minEnd = addDays(today, SCHEDULE_DAYS - 1);
  return { start, end: last > minEnd ? last : minEnd };
}

export interface WaitlistLike {
  id: string;
  person_id: string;
  target_service: string;
  priority: string;
  status: string;
}

const WAITLIST_COLUMN_IDS = ["waiting", "booked", "treated", "removed"] as const;

export const waitlistColumns = (t: Translate): KanbanColumn[] =>
  WAITLIST_COLUMN_IDS.map((id) => ({ id, title: t(`waitlist.column.${id}`) }));

const PRIORITY_RANK: Record<string, number> = { emergency: 0, two_week_wait: 1, urgent: 2, routine: 3 };

/** Catalogue key for a waitlist priority. */
export const priorityKey = (p: string): string => `priority.${p}`;

export function waitlistCards(rows: WaitlistLike[], t: Translate): KanbanCard[] {
  return [...rows]
    .sort((a, b) => (PRIORITY_RANK[a.priority] ?? 9) - (PRIORITY_RANK[b.priority] ?? 9))
    .map((w) => ({
      id: w.id,
      columnId: (WAITLIST_COLUMN_IDS as readonly string[]).includes(w.status) ? w.status : "waiting",
      // Subtitle and badges are separate text on the card. Since kanban 0.8.1 the board names the
      // cell by all of it, so a screen-reader user hears what a sighted one sees (WCAG 2.5.3).
      // (0.8.0 named it by the title alone, which forced everything into the title.)
      title: w.target_service,
      subtitle: t("waitlist.patient", { id: w.person_id.slice(0, 8) }),
      badges: [t(priorityKey(w.priority))],
    }));
}

export interface PersonLike {
  id?: string;
  name?: unknown;
  birth_date?: string;
  date_of_birth?: string;
  [k: string]: unknown;
}

type NameRecord = {
  given?: unknown;
  family?: unknown;
  text?: unknown;
  use?: unknown;
  use_type?: unknown;
  period?: { start?: unknown; end?: unknown } | null;
};

const asList = (v: unknown): unknown[] => (Array.isArray(v) ? v : v == null ? [] : [v]);
const nameUse = (n: unknown): string => {
  const o = (n ?? {}) as NameRecord;
  return String(o.use ?? o.use_type ?? "").toLowerCase();
};

/** Whether a name is still the person's on `today` (`YYYY-MM-DD`). A period may give only a year, or a year and month. */
function isCurrent(n: unknown, today: string): boolean {
  if (nameUse(n) === "old") return false;
  const period = ((n ?? {}) as NameRecord).period;
  const start = typeof period?.start === "string" ? period.start.split("T", 1)[0]! : "";
  const end = typeof period?.end === "string" ? period.end.split("T", 1)[0]! : "";
  return today.slice(0, start.length) >= start && (!end || today.slice(0, end.length) <= end);
}

/** The name a person is recorded under: the one marked `official`, else the first that is still theirs, else the first. */
function recordedName(p: PersonLike, today: string): unknown {
  const names = asList(p.name);
  const current = names.filter((n) => isCurrent(n, today));
  return current.find((n) => nameUse(n) === "official") ?? current[0] ?? names[0];
}

const givenNames = (n: unknown): string[] =>
  asList(((n ?? {}) as NameRecord).given)
    .filter((g): g is string => typeof g === "string")
    .map((g) => g.trim())
    .filter(Boolean);

/** The day in UTC, by which the server reads a period too. It is compared, and never shown. */
const today = (): string => new Date().toISOString().split("T", 1)[0]!;

/**
 * Person names arrive as a string or as `{given, family, text}` (possibly arrays). The given names after the first are
 * the middle names. The parts are optional: a name with neither is shown from its `text`, so a mononym or an unsplit
 * full name is not shown as blank.
 */
export function personName(p: PersonLike): string {
  const n = recordedName(p, today());
  if (typeof n === "string") return n;
  if (n && typeof n === "object") {
    const o = n as NameRecord;
    const parts = [...givenNames(n), typeof o.family === "string" ? o.family.trim() : ""].filter(Boolean).join(" ");
    return parts || (typeof o.text === "string" ? o.text.trim() : "");
  }
  return "";
}

/**
 * The given name a person goes by when it is not their first, such as a middle name (FR-283): the one marked `usual`.
 * Empty when they go by the first. The server reads it the same way (`communication::names`).
 */
export function goesBy(p: PersonLike): string {
  const recorded = recordedName(p, today());
  const usual = [...asList(p.name).filter((n) => n !== recorded), ...asList(p.additional_names)].find(
    (n) => nameUse(n) === "usual" && isCurrent(n, today()),
  ) as NameRecord | undefined;
  if (!usual) return "";
  const whole = !usual.family && typeof usual.text === "string" ? usual.text.trim() : "";
  const called = givenNames(usual)[0] ?? whole;
  return called === givenNames(recorded)[0] ? "" : called;
}

export function patientRows(rows: PersonLike[]): Record<string, unknown>[] {
  return rows.map((p) => ({
    id: p.id ?? "",
    name: personName(p),
    goesBy: goesBy(p),
    birthDate: p.birth_date ?? p.date_of_birth ?? "",
  }));
}

// ---- Tolerances ------------------------------------------------------------------------------

/** A mark for each tier, so the tier is never carried by colour alone. */
export const RAG_MARK: Record<string, string> = { green: "✓", amber: "!", red: "✕", no_data: "–" };

/** The tiers a page may be asked to show; anything else is treated as no data. */
export const ragOf = (r: string): "green" | "amber" | "red" | "no_data" =>
  r === "green" || r === "amber" || r === "red" ? r : "no_data";

/** A tolerance amount as text: a share as a percentage, weeks and days as a number with a unit key. */
export function toleranceAmount(value: number, unit: string, locale: string): { text: string; unitKey: string | null } {
  if (unit === "share") {
    return {
      text: new Intl.NumberFormat(locale, { style: "percent", maximumFractionDigits: 1 }).format(value),
      unitKey: null,
    };
  }
  const text = new Intl.NumberFormat(locale, { maximumFractionDigits: 1 }).format(value);
  return { text, unitKey: unit === "weeks" || unit === "days" ? `tol.unit.${unit}` : null };
}

/**
 * Who did something, as a person reads it. The API records an action taken through the UI as
 * `svc:<service> for <person>` (it is the service's word for who the person is); the page shows the person.
 */
export function actorShown(recorded: string | null | undefined): string {
  const s = (recorded ?? "").trim();
  const m = /^svc:\S+ for (.+)$/.exec(s);
  return (m?.[1] ?? s).trim();
}
