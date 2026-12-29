// @vitest-environment node
import { describe, expect, it } from "vitest";
import {
  actorShown,
  appointmentEvents,
  noshowText,
  appointmentGantt,
  ganttRange,
  scheduleWindow,
  shownIn,
  patientRows,
  goesBy,
  personName,
  statusKey,
  waitlistCards,
  waitlistColumns,
} from "#lib/views.js";
import { translate } from "#lib/i18n.svelte.js";
import { ensureAllLocales } from "#lib/i18n.svelte.js";

// Only English is loaded at the start (the browser loads a page's language on demand); these read them all.
await ensureAllLocales();

// English and Welsh stand-ins for the reactive `t`, so these stay pure.
const en = (key: string, values?: Record<string, string | number>) => translate(key, "en-001", values);
const cy = (key: string, values?: Record<string, string | number>) => translate(key, "cy-001", values);

const appt = (id: string, start: string, status = "booked", reason: string | null = null) => ({
  id,
  person_id: "p1",
  start_datetime: start,
  end_datetime: start.replace(/T(\d\d)/, (_, h) => `T${String(Number(h) + 1).padStart(2, "0")}`),
  status,
  reason,
});

describe("appointmentEvents", () => {
  it("maps to one-day calendar events with time and status", () => {
    const [e] = appointmentEvents([appt("a", "2026-10-20T09:30:00Z", "booked", "Check-up")], en);
    expect(e).toMatchObject({ id: "a", date: "2026-10-20", title: "09:30 Check-up", done: false });
    expect(e?.values).toEqual({ time: "09:30–10:30", status: "Booked" });
  });
  it("speaks the reader's language for the status and the generic title", () => {
    const [e] = appointmentEvents([appt("a", "2026-10-20T09:30:00Z", "booked")], cy);
    expect(e?.title).toBe("09:30 Apwyntiad");
    expect(e?.values).toEqual({ time: "09:30–10:30", status: "Wedi'i archebu" });
  });
  it("marks fulfilled as done and falls back to a generic title", () => {
    const [e] = appointmentEvents([appt("a", "2026-10-20T09:30:00Z", "fulfilled")], en);
    expect(e?.done).toBe(true);
    expect(e?.title).toBe("09:30 Appointment – Completed");
  });
  it("formats dates and times in the configured clinic time zone across DST and midnight", () => {
    const [summer] = appointmentEvents(
      [appt("s", "2026-07-15T08:30:00Z", "booked", "Check-up")],
      en,
      [],
      [],
      "Europe/London",
    );
    expect(summer).toMatchObject({ date: "2026-07-15", title: "09:30 Check-up" });
    expect(summer?.values?.time).toBe("09:30–10:30");
    const [late] = appointmentEvents(
      [
        {
          id: "l",
          person_id: "p1",
          start_datetime: "2026-07-15T23:30:00Z",
          end_datetime: "2026-07-16T00:00:00Z",
          status: "booked",
          reason: "Night",
        },
      ],
      en,
      [],
      [],
      "Europe/London",
    );
    expect(late).toMatchObject({ date: "2026-07-16", title: "00:30 Night" });
    expect(late?.values?.time).toBe("00:30–01:00");
  });
});

describe("reasonable adjustments (NEW-6)", () => {
  const rows = [appt("a", "2026-10-20T09:30:00Z"), appt("b", "2026-10-21T09:30:00Z")];
  const needs = [{ appointment_id: "a", adjustments: [{ code: "large_print" }, { code: "step_free" }] }];
  it("adds the adjustments, from the catalogue, only to the appointment whose patient has any", () => {
    const [a, b] = appointmentEvents(rows, en, [], needs);
    expect(a?.values?.adjustments).toBe("Large print; Step-free access");
    expect(b?.values).not.toHaveProperty("adjustments");
  });
  it("speaks the reader's language and ignores any text the API might send", () => {
    const [a] = appointmentEvents(
      rows,
      cy,
      [],
      [{ ...needs[0]!, adjustments: [{ code: "large_print", display: "<b>x</b>" } as never] }],
    );
    expect(a?.values?.adjustments).toBe("Print bras");
  });
});

describe("statusKey", () => {
  it("names a catalogue entry, and did-not-attend is words in English", () => {
    expect(statusKey("no_show")).toBe("status.no_show");
    expect(en(statusKey("no_show"))).toBe("Did not attend");
  });
});

describe("shownIn", () => {
  it("shows an instant on the clinic's clock, whatever the server's is (FND-39)", () => {
    expect(shownIn("Europe/London", "en-GB", "2026-07-15T08:30:00Z")).toBe("15 Jul 2026, 09:30");
    expect(shownIn("Europe/London", "en-GB", "2026-07-15T23:30:00Z", "date")).toBe("16 Jul 2026");
  });
});

describe("appointmentGantt", () => {
  it("says in words that a visit was cancelled or missed, and nothing for one that is booked (FND-36)", () => {
    const at = "2026-10-20T09:00:00Z";
    const labels = (translate: typeof en) =>
      appointmentGantt([appt("a", at, "booked"), appt("b", at, "cancelled"), appt("c", at, "no_show")], translate)
        .filter((x) => x.parentId)
        .map((x) => x.label);
    expect(labels(en)).toEqual([
      "09:00 Appointment",
      "09:00 Appointment – Cancelled",
      "09:00 Appointment – Did not attend",
    ]);
    expect(labels(cy)[1]).toBe(`09:00 Apwyntiad – ${cy("status.cancelled")}`);
  });

  it("groups appointments under one parent per day, in time order", () => {
    const tasks = appointmentGantt(
      [appt("b", "2026-10-20T11:00:00Z"), appt("a", "2026-10-20T09:00:00Z"), appt("c", "2026-10-21T09:00:00Z")],
      en,
    );
    expect(tasks.filter((t) => !t.parentId).map((t) => t.id)).toEqual(["day:2026-10-20", "day:2026-10-21"]);
    expect(tasks.filter((t) => t.parentId === "day:2026-10-20").map((t) => t.id)).toEqual(["a", "b"]);
  });
});

describe("ganttRange", () => {
  it("covers at least the four weeks from today", () => {
    expect(ganttRange([], "2026-10-18")).toEqual({ start: "2026-10-18", end: "2026-11-14" });
  });
  it("stretches to the last appointment and back to an earlier one", () => {
    const r = ganttRange([appt("a", "2026-10-10T09:00:00Z"), appt("b", "2026-11-20T09:00:00Z")], "2026-10-18");
    expect(r).toEqual({ start: "2026-10-10", end: "2026-11-20" });
  });
});

describe("scheduleWindow (FR-10)", () => {
  const at = (iso: string) => scheduleWindow("Europe/London", Date.parse(iso));

  it("starts at the clinic's midnight, so a summer 00:30 visit is in it", () => {
    const w = at("2026-07-10T12:00:00Z");
    expect(w).toEqual({ today: "2026-07-10", from: "2026-07-09T23:00:00.000Z", to: "2026-08-06T23:00:00.000Z" });
    expect("2026-07-09T23:30:00.000Z" >= w.from).toBe(true);
  });
  it("takes today from the clinic's clock, not UTC's", () => {
    expect(at("2026-07-09T23:30:00Z").today).toBe("2026-07-10");
  });
  it("is 28 civil days across either clock change", () => {
    expect(at("2026-10-20T09:00:00Z")).toMatchObject({
      from: "2026-10-19T23:00:00.000Z",
      to: "2026-11-17T00:00:00.000Z",
    });
    expect(at("2027-03-20T09:00:00Z")).toMatchObject({
      from: "2027-03-20T00:00:00.000Z",
      to: "2027-04-16T23:00:00.000Z",
    });
  });
  it("uses the first instant of the clinic day when midnight is skipped or repeated", () => {
    // Santiago advanced from 23:59 to 01:00. Amman had two midnights.
    expect(scheduleWindow("America/Santiago", Date.parse("2024-09-08T12:00:00Z")).from).toBe(
      "2024-09-08T04:00:00.000Z",
    );
    expect(scheduleWindow("Asia/Amman", Date.parse("2021-10-29T12:00:00Z")).from).toBe("2021-10-28T21:00:00.000Z");
  });
  it("uses the same rule for the exclusive end, even when the whole date is skipped", () => {
    expect(scheduleWindow("America/Santiago", Date.parse("2024-08-11T12:00:00Z")).to).toBe("2024-09-08T04:00:00.000Z");
    // Apia advanced from 29 to 31 December 2011.
    expect(scheduleWindow("Pacific/Apia", Date.parse("2011-12-02T12:00:00Z")).to).toBe("2011-12-30T10:00:00.000Z");
  });
  it("stays 28 civil days at UTC+12 and farther east or west", () => {
    const instant = Date.parse("2026-12-07T00:00:00Z");
    expect(scheduleWindow("Pacific/Auckland", instant)).toEqual({
      today: "2026-12-07",
      from: "2026-12-06T11:00:00.000Z",
      to: "2027-01-03T11:00:00.000Z",
    });
    expect(scheduleWindow("Pacific/Kiritimati", instant)).toEqual({
      today: "2026-12-07",
      from: "2026-12-06T10:00:00.000Z",
      to: "2027-01-03T10:00:00.000Z",
    });
    expect(scheduleWindow("Pacific/Honolulu", instant)).toEqual({
      today: "2026-12-06",
      from: "2026-12-06T10:00:00.000Z",
      to: "2027-01-03T10:00:00.000Z",
    });
  });
});

describe("waitlistCards", () => {
  it("orders by clinical priority and files unknown statuses under waiting", () => {
    const cards = waitlistCards(
      [
        { id: "1", person_id: "aaaaaaaa-1", target_service: "ENT", priority: "routine", status: "waiting" },
        { id: "2", person_id: "bbbbbbbb-2", target_service: "ENT", priority: "emergency", status: "mystery" },
      ],
      en,
    );
    expect(cards.map((c) => c.id)).toEqual(["2", "1"]);
    expect(cards[0]).toMatchObject({ columnId: "waiting", title: "ENT", badges: ["Emergency"] });
    expect(cards[0]?.subtitle).toMatch(/^Patient .*bbbbbbbb/);
  });
});

describe("waitlistColumns", () => {
  it("titles each column from the catalogue", () => {
    expect(waitlistColumns(en).map((c) => c.title)).toEqual(["Waiting", "Booked", "Treated", "Removed"]);
    expect(waitlistColumns(cy)[0]?.title).toBe("Yn aros");
  });
});

describe("personName / patientRows", () => {
  it("handles strings, objects and arrays", () => {
    expect(personName({ name: "Ada Lovelace" })).toBe("Ada Lovelace");
    expect(personName({ name: { given: ["Ada", "A"], family: "Lovelace" } })).toBe("Ada A Lovelace");
    expect(personName({ name: [{ given: "Grace", family: "Hopper" }] })).toBe("Grace Hopper");
    expect(personName({})).toBe("");
  });
  it("shows a name that has no family part, or is held only as text", () => {
    expect(personName({ name: { given: ["Sukarno"] } })).toBe("Sukarno");
    expect(personName({ name: { text: " Björk " } })).toBe("Björk");
    expect(personName({ name: [{ text: "毛泽东" }] })).toBe("毛泽东");
    expect(personName({ name: { text: "Ada Lovelace", given: "Ada", family: "Lovelace" } })).toBe("Ada Lovelace");
    expect(personName({ name: { text: 7 } })).toBe("");
  });
  it("maps rows for the grid", () => {
    expect(patientRows([{ id: "x", name: "A B", birth_date: "1990-01-02" }])).toEqual([
      { id: "x", name: "A B", goesBy: "", birthDate: "1990-01-02" },
    ]);
  });
  it("shows every middle name, and the one a person goes by (FR-283)", () => {
    const name = { use_type: "official", given: ["Jane", "Marie", "Anne"], family: "Doe" };
    const usual = { use_type: "usual", given: ["Marie"], family: "Doe" };
    expect(patientRows([{ id: "x", name, additional_names: [{ use: "maiden", given: ["Jo"] }, usual] }])).toEqual([
      { id: "x", name: "Jane Marie Anne Doe", goesBy: "Marie", birthDate: "" },
    ]);
    // As FHIR lists them, in either order; and held only as text.
    expect(personName({ name: [usual, name] })).toBe("Jane Marie Anne Doe");
    expect(goesBy({ name: [usual, name] })).toBe("Marie");
    expect(goesBy({ name, additional_names: [{ use: "usual", text: " Marie " }] })).toBe("Marie");
  });
  it("does not call a person by a name that is not theirs now, or is not the usual one", () => {
    const name = { given: ["Jane", "Marie"], family: "Doe" };
    for (const other of [
      { use: "old", given: ["Marie"] },
      { use: "nickname", given: ["Marie"] },
      { use: "usual", given: ["Marie"], period: { end: "2025" } },
      { use: "usual", given: ["Marie"], period: { start: "2999-01" } },
      { use: "usual", given: ["Jane"] },
      { use: "usual", family: "Doe", text: "Ms Doe" },
    ]) {
      expect(goesBy({ name, additional_names: [other] })).toBe("");
    }
    const thisYear = new Date().toISOString().slice(0, 4);
    const now = { use: "usual", given: ["Marie"], period: { start: thisYear, end: thisYear } };
    expect(goesBy({ name, additional_names: [now] })).toBe("Marie");
    // The only name may itself be marked usual, and a former one gives way to the current one.
    expect(goesBy({ name: { ...name, use: "usual" } })).toBe("");
    expect(personName({ name: [{ use: "old", given: ["Jo"] }, name] })).toBe("Jane Marie Doe");
  });
});

describe("the no-show support flag (CAP-12)", () => {
  const catalogue: Record<string, string> = {
    "noshow.band.high": "High",
    "noshow.band.low": "Low",
    "noshow.band.medium": "Medium",
    "noshow.sample": "Based on {n} past visits",
    "noshow.points": "{points} points",
    "noshow.factor.past_visits": "Past visits",
    "noshow.factor.lead_time": "Lead time",
    "noshow.factor.age_band": "Age band",
    "noshow.factor.day_and_time": "Day and time",
    "noshow.factor.base_rate": "Base rate",
  };
  const tt = (k: string, v?: Record<string, string | number>) =>
    (catalogue[k] ?? k).replace(/\{(\w+)\}/g, (_, n) => String(v?.[n] ?? ""));
  const flag = {
    appointment_id: "a",
    band: "high" as const,
    sample_size: 4,
    factors: [
      { name: "base_rate", effect_points: 10 },
      { name: "past_visits", effect_points: 62 },
      { name: "lead_time", effect_points: 2 },
      { name: "age_band", effect_points: 0 },
    ],
  };

  it("says the band in words and with a shape, never colour alone, with the reasons", () => {
    const text = noshowText(flag, tt);
    expect(text).toContain("▲ High.");
    expect(text).toContain("Based on 4 past visits.");
    expect(text).toContain("Past visits");
    expect(text).toContain("Lead time");
    expect(text, "no number while the weights are uncalibrated").not.toMatch(/\d+%|points/);
    expect(text, "a factor that did not move it is not listed").not.toContain("Age band");
    expect(text, "the base rate is not a reason").not.toContain("Base rate");
  });

  it("renders label-only reasons before calibration", () => {
    const text = noshowText({ ...flag, factors: [{ name: "past_visits" }] }, tt);
    expect(text).toContain("Past visits");
    expect(text).not.toMatch(/%|points|undefined/);
  });

  it("shows the percentage and the point sizes only once the server sends them (calibrated)", () => {
    const text = noshowText({ ...flag, probability_percent: 74 }, tt);
    expect(text).toContain("▲ High, 74%.");
    expect(text).toContain("Past visits +62 points");
  });

  it("uses a different shape for each band", () => {
    const shapes = (["low", "medium", "high"] as const).map((band) => noshowText({ ...flag, band }, tt).split(" ")[0]);
    expect(new Set(shapes).size).toBe(3);
  });

  it("adds a support value only to the appointment that has a flag, and leaves the others as they were", () => {
    const rows = [appt("a", "2026-10-20T09:30:00Z", "booked"), appt("b", "2026-10-21T09:30:00Z", "booked")];
    const [a, b] = appointmentEvents(rows, tt, [flag]);
    expect(a.values?.support).toContain("High");
    expect(b.values && "support" in b.values).toBe(false);
    // With no flags at all the events are what they were before the score existed.
    expect(appointmentEvents(rows, tt).every((e) => !(e.values && "support" in e.values))).toBe(true);
  });
});

describe("actorShown (FR-248)", () => {
  it("shows the person an action through the UI was for, not the service that carried it", () => {
    expect(actorShown("svc:pas-ui for admin-1")).toBe("admin-1");
    expect(actorShown("svc:pas-ui for Ada Lovelace")).toBe("Ada Lovelace");
  });
  it("shows anyone else as recorded, and nobody as nothing", () => {
    expect(actorShown("nurse-7")).toBe("nurse-7");
    expect(actorShown("svc:pas-ui")).toBe("svc:pas-ui");
    expect(actorShown(null)).toBe("");
    expect(actorShown(undefined)).toBe("");
  });
});

describe("patientRows (QUAL-40 finding 10)", () => {
  it("keeps mononyms, text-only names and usual names without assuming a family part", () => {
    const rows = patientRows([
      { id: "p-1", name: { text: "Suharto" } },
      { id: "p-2", name: { family: "Zhou" } },
      {
        id: "p-3",
        name: { family: "Doe", given: ["Jane", "Marie"] },
        additional_names: [{ use_type: "usual", given: ["Marie"] }],
      },
      { id: "p-4" },
    ]);
    expect(rows.map((r) => [r.name, r.goesBy])).toEqual([
      ["Suharto", ""],
      ["Zhou", ""],
      ["Jane Marie Doe", "Marie"],
      ["", ""],
    ]);
  });
});
