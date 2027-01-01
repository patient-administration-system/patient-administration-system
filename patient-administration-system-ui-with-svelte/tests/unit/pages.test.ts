// Pass each route's own load result to its component. The browser suite also uses this typed PAS fixture.
// Bind it to a free loopback port so concurrent test runs have independent data.
import { once } from "node:events";
import { render, cleanup, fireEvent, waitFor } from "@testing-library/svelte";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import type { Component } from "svelte";
import type { ActionData as Reply } from "../../src/routes/r/[token]/$types.js";

const env = vi.hoisted(() => ({
  OIDC_ISSUER: "",
  OIDC_CLIENT_ID: "",
  PAS_API_URL: "",
  PAS_API_TOKEN: "test",
  PAS_API_TOKEN_FILE: "",
  PAS_TIMEZONE: "Europe/London",
}));
vi.mock("$app/env/private", () => env);
vi.mock("$app/state", () => ({
  page: { url: new URL("http://ui.test/en-001/home"), status: 404, error: { message: "missing" } },
}));

beforeAll(async () => {
  vi.stubEnv("MOCK_PORT", "0");
  vi.stubEnv("ISSUER_URL", undefined);
  const { mockApi } = await import("../e2e/support/pas-mock.js");
  if (!mockApi.listening) await once(mockApi, "listening");
  const address = mockApi.address();
  if (!address || typeof address === "string") throw new Error("Missing mock API port");
  env.PAS_API_URL = "http://127.0.0.1:" + address.port;
  return () => new Promise<void>((resolve) => mockApi.close(() => resolve()));
});
afterAll(() => {
  vi.unstubAllEnvs();
});
afterEach(cleanup);

const pages = import.meta.glob<{ default: Component }>("../../src/routes/**/+page.svelte");
const loaders = import.meta.glob<{ load: (event: unknown) => unknown }>("../../src/routes/**/+page.server.ts");
const personId = "00000000-0000-0000-0000-000000000000";
const token = "a".repeat(64);
// Each page with its reader, its heading, and what it says of the fixture (FND-190): whose record, when and how much.
const cases = [
  ["home", "staff", "Home", ["Rides to arrange by hand: 2.", "14 Jul 2027, 9:30 am: no transport provider is set up"]],
  ["patients?q=Ada", "staff", "Patients", ["Ada Lovelace1815-12-1000000000-0000-0000-0000-000000000000"]],
  [
    "history?appointment=44444444-4444-4444-4444-444444444444",
    "staff",
    "Appointment and message history",
    ["Bookedclerk", "The patient cancelled (Refused)Passed to staff"],
  ],
  [
    "history?patient=" + personId,
    "staff",
    "Appointment and message history",
    ["Text from the patient: wants another timePassed to staff"],
  ],
  ["history", "staff", "Appointment and message history", ["Patient id"]],
  [
    "appointments",
    "staff",
    "Appointments",
    ["09:00 Knee review Booked", "17:00 Eye test – Did not attend Did not attend"],
  ],
  ["schedule", "staff", "Schedule: next four weeks", ["09:00 Knee review", "16:00 Hip review – Cancelled"]],
  [
    "enquiry?patient=" + personId,
    "staff",
    "Patient enquiry",
    ["Appointments 1 Oct 2026: Did not attend", "1 Oct 2026: general, Returned with advice"],
  ],
  ["wards", "staff", "Ward overview", ["General Hospital Ward 7"]],
  [
    "wards?ward=" + personId,
    "staff",
    "Ward overview",
    [
      "1 of 2 beds occupied",
      "R1B1Occupied00000000-0000-0000-0000-0000000000001 Oct 2026, 1:00 am3",
      "R1B2AvailableEmpty",
    ],
  ],
  [
    "suspicions",
    "staff",
    "Suspected conditions",
    ["CancerLung2 Jan 202670✕ Past 62 days", "Obstructive sleep apnoea–1 Feb 202640– No target set"],
  ],
  ["waitlist", "staff", "Waitlist", ["general Patient 00000000 Urgent"]],
  ["waits", "staff", "Long waits: still needed?", ["00000000-0000-0000-0000-000000000000orthopaedics31Never"]],
  [
    "work?view=all",
    "staff",
    "Work queue",
    ["1 overdue and 0 due by", "Ring the patient about their appointmentBookingNormal", "OverdueYou"],
  ],
  [
    "tolerances",
    "admin",
    "Tolerances: red, amber, green",
    ["19 weeks18 weeks2 weeks8 weeks120", "cardiologyAppointments missed without notice✕ Red21%8%2%6%80"],
  ],
  [
    "admin/reminders",
    "admin",
    "Reminder templates",
    [
      "appointment_reminder (en-001) Subject Appointment reminder Message Hello {{ patient.name.given }} Channels WhatsAppSMS",
    ],
  ],
  [
    "inspector",
    "aggregates-only",
    "Anonymous figures",
    ["1,234 appointments in the period. 2 groups withheld.", "Completed1,100Did not attendWithheldCancelledWithheld"],
  ],
  [
    "inspector?report=refills",
    "aggregates-only",
    "Anonymous figures",
    ["Overall refill rate: 60%.", "Same day20015075%25%3 to 6 daysWithheld"],
  ],
  [
    "my/appointments",
    "patient",
    "My appointments",
    ["2030-01-1510:00–10:30Eye clinicBooked", "2026-11-0309:30–10:00Knee reviewBooked"],
  ],
  [
    "my/messages",
    "patient",
    "My messages",
    ["Your appointment letter 16 Jul 2026 Dewch â'ch rhestr o feddyginiaethau. Diolch."],
  ],
  ["privacy", "", "Privacy", ["kept in a cookie named locale for a year"]],
  ["signin", "", "Sign in", ["Sign-in is not configured on this server"]],
  [
    "o/[token]",
    "",
    "An appointment has become free",
    ["An appointment is free on Thursday, 5 November 2026 at 2:00 pm."],
  ],
  ["r/[token]", "", "Your appointment", ["Your appointment is on Tuesday, 3 November 2026 at 9:30 am."]],
] as const;

// Tests which change a loader result use the generated types for that route.
type Results = {
  enquiry: import("../../src/routes/enquiry/$types.js").PageServerData;
  work: import("../../src/routes/work/$types.js").PageServerData;
  tolerances: import("../../src/routes/tolerances/$types.js").PageServerData;
  waits: import("../../src/routes/waits/$types.js").PageServerData;
  "admin/reminders": import("../../src/routes/admin/reminders/$types.js").PageServerData;
};
type PathOnly<P> = P extends `${infer Path}?${string}` ? Path : P;
type Result<P> = PathOnly<P> extends keyof Results ? Results[PathOnly<P>] : Record<string, unknown>;

async function pageFor<P extends string>(path: P, role = "staff") {
  const url = new URL(path, "http://ui.test/");
  const route = "../../src/routes" + url.pathname;
  const user = { sub: "tester", name: "Test user", roles: [role], personId };
  const locals = { locale: "en-001", oidc: role ? { user } : null };
  const load = loaders[route + "/+page.server.ts"];
  const data = load ? await (await load()).load({ url, locals, fetch, params: { token }, setHeaders: vi.fn() }) : {};
  const component = await pages[route + "/+page.svelte"]!();
  return { component: component.default, data: data as Result<P> };
}
/** The text of a page on one line, without the marks that keep right-to-left names in place. */
const shown = (e: Element | null | undefined) =>
  (e?.textContent ?? "")
    .replace(/[\u{2066}-\u{2069}]/gu, "")
    .replace(/\s+/g, " ")
    .trim();

it.each(cases)(
  "%s renders its own response for %s",
  async (path, role, title, says) => {
    const { component, data } = await pageFor(path, role);
    const result = render(component, { props: { data, form: null } });
    expect(result.getByRole("heading", { level: 1 }).textContent).toBe(title);
    expect(result.container.textContent).not.toContain("Invalid Date");
    expect(result.container.textContent).not.toContain("undefined");
    for (const text of says) expect(shown(result.container)).toContain(text);
  },
  45000,
);

it("renders the signed-in navigation in the URL's language, and Escape returns focus to the language control", async () => {
  const { createRawSnippet } = await import("svelte");
  const layout = await import("../../src/routes/+layout.svelte");
  const server = await import("../../src/routes/+layout.server.js");
  const universal = await import("../../src/routes/+layout.js");
  const { reroute } = await import("../../src/hooks.js");
  const { localeRedirect } = await import("#lib/locales.js");
  const { i18n } = await import("#lib/i18n.svelte.js");
  const url = new URL("https://ui.test/cy-001/home");
  expect(reroute({ url, fetch })).toBe("/home");
  expect(localeRedirect(url, "en-001")).toBeNull();
  expect(localeRedirect(new URL("https://ui.test/home?x=1#s"), "cy-001")).toEqual({
    status: 307,
    location: "/cy-001/home?x=1#s",
  });
  const locals = { locale: "cy-001", theme: "light", oidc: { user: { name: "Alex", roles: ["staff"] } } };
  const { load } = await import("../../src/routes/+page.server.js");
  expect(() => load({ locals } as never)).toThrow(expect.objectContaining({ status: 303, location: "/cy-001/home" }));
  const data = (await universal.load({
    url,
    data: await server.load({ locals } as never),
  } as never)) as import("../../src/routes/$types.js").LayoutData;
  const view = render(layout.default, {
    props: { data, children: createRawSnippet(() => ({ render: () => "<p>Page</p>" })) } as never,
  });
  expect(document.documentElement.lang).toBe("cy-001");
  expect(view.container.querySelector("nav a")?.getAttribute("href")).toBe("/cy-001/home");
  expect(view.container.textContent).toContain("Alex");
  const menu = view.container.querySelector("details.languages")!;
  expect(menu.querySelectorAll("a")).toHaveLength(i18n.locales.length);
  menu.setAttribute("open", "");
  menu.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  expect(menu.hasAttribute("open")).toBe(false);
  expect(document.activeElement).toBe(menu.querySelector("summary"));
  await view.rerender({ data: { ...data, userName: null, nav: [] } });
  expect(view.container.querySelector('a[href="/cy-001/signin"]')).not.toBeNull();
  view.unmount();
  i18n.set("en-001");
});

it("shows a translated error without echoing the server message", async () => {
  const { default: component } = await import("../../src/routes/+error.svelte");
  const { container } = render(component);
  expect(container.textContent).toContain("404");
  expect(container.textContent).not.toContain("missing");
});

it("a truncated list keeps both links and states its limit", async () => {
  const { default: component } = await import("#lib/ListCut.svelte");
  const view = render(component, { props: { at: 7, next: "?cursor=b", first: "/work" } });
  expect(view.getByTestId("list-cut").textContent).toContain("7");
  expect(view.getByTestId("list-first").getAttribute("href")).toBe("/work");
  expect(view.getByTestId("list-next").getAttribute("href")).toBe("?cursor=b");
});

// Follow each action through the page that consumes its result, including a second use.
function linkEvent(digit: string, fields: Record<string, string> = {}) {
  return {
    params: { token: digit.repeat(64) },
    fetch,
    setHeaders: vi.fn(),
    request: new Request("http://ui.test/", { method: "POST", body: new URLSearchParams(fields) }),
  };
}

it.each([
  ["1", "accept", "accepted", "Your appointment is on"],
  ["2", "decline", "declined", "Thank you"],
  ["9", "accept", "gone", "just been taken"],
])("an offer answered as %s cannot be answered again", async (digit, action, result, message) => {
  const { actions, load } = await import("../../src/routes/o/[token]/+page.server.js");
  const { default: component } = await import("../../src/routes/o/[token]/+page.svelte");
  const event = linkEvent(digit);
  const data = await load(event as never);
  const form = await actions[action]!(event as never);
  expect(form).toMatchObject({ result });
  const view = render(component, { props: { data, form } as never });
  expect(view.getByRole("status").textContent).toContain(message);
  const again = await actions[action]!(event as never);
  expect(again).toMatchObject({ status: 409, data: { state: "used" } });
  await view.rerender({ form: again!.data });
  expect(view.getByRole("status").textContent).toContain("already been used");
  expect(await load(linkEvent("0") as never)).toMatchObject({ state: "invalid" });
});

it("asking for help and opening cancellation both keep the link usable", async () => {
  const { actions, load } = await import("../../src/routes/r/[token]/+page.server.js");
  const { default: component } = await import("../../src/routes/r/[token]/+page.svelte");
  const event = linkEvent("3", { barrier: "cost" });
  const data = await load(event as never);
  const form = await actions.help!(event as never);
  const view = render(component, { props: { data, form } as never });
  expect(view.getByRole("status").textContent).toContain("please call");
  await view.rerender({ form: (await actions.cancel!(event as never)) as Reply });
  expect(view.getAllByRole("radio").length).toBeGreaterThan(1);
  expect(await load(event as never)).toMatchObject({ state: "open" });
  await view.rerender({ form: (await actions.cancelSure!(event as never)) as Reply });
  expect(view.container.textContent).toContain("Help for cost");
  const again = await actions.confirm!(event as never);
  expect(again).toMatchObject({ status: 409, data: { state: "used" } });
  await view.rerender({ form: again!.data });
  expect(view.getByRole("status").textContent).toContain("already been used");
});

it.each(["a", "b"])("the chosen slot can be booked or taken by someone else (%s)", async (digit) => {
  const { actions, load } = await import("../../src/routes/r/[token]/+page.server.js");
  const { default: component } = await import("../../src/routes/r/[token]/+page.svelte");
  const event = linkEvent(digit);
  const data = await load(event as never);
  const form = await actions.reschedule!(event as never);
  const view = render(component, { props: { data, form } as never });
  const choices = view.container.querySelectorAll<HTMLInputElement>('input[name="slot_id"]');
  expect(choices).toHaveLength(2);
  const slot_id = choices[0]!.value;
  const book = () => actions.rebook!(linkEvent(digit, { slot_id }) as never);
  const answer = await book();
  if (digit === "a") {
    await view.rerender({ form: answer as Reply });
    expect(view.getByRole("status").textContent).toContain("has moved");
    expect(await book()).toMatchObject({ status: 409, data: { state: "used" } });
  } else {
    expect(answer).toMatchObject({ status: 409, data: { retry: true } });
    await view.rerender({ form: answer!.data });
    expect(view.getByRole("status").textContent).toContain("just been taken");
  }
});

it("an unknown reply link stays invalid even after a failed booking", async () => {
  const { actions, load } = await import("../../src/routes/r/[token]/+page.server.js");
  const event = linkEvent("0", { slot_id: personId });
  expect(await load(event as never)).toMatchObject({ state: "invalid" });
  expect(await actions.rebook!(event as never)).toMatchObject({ status: 404, data: { state: "invalid" } });
});

it.each([
  ["patients?q=Alex", { rows: [] }, "No patients match"],
  ["waitlist?service=Clinic", { entries: [] }, "Nobody is waiting for"],
  ["wards", { places: [] }, "No wards are set up"],
  ["history", { rows: [] }, "Nothing is recorded"],
  ["suspicions", { rows: [] }, "No open suspected conditions"],
  ["schedule", { appointments: [] }, "No appointments are booked"],
  ["my/messages", { messages: [] }, "You have no messages"],
  ["my/appointments", { upcoming: [], past: [] }, "You have no appointments."],
  ["my/appointments", { upcoming: [] }, "You have no appointments coming up."],
  ["inspector", { rows: [] }, "There are no figures for this period"],
] as const)("describes empty results for %s", async (path, empty, message) => {
  const role = path.startsWith("my/") ? "patient" : path === "inspector" ? "aggregates-only" : "staff";
  const { component, data } = await pageFor(path, role);
  const view = render(component, { props: { data: { ...data, ...empty } } });
  expect(view.container.textContent).toContain(message);
});

it.each(["wards?ward=bad", "history?patient=bad", "enquiry?patient=bad"])(
  "%s says that a malformed identifier is not one",
  async (path) => {
    const { component, data } = await pageFor(path);
    const view = render(component, { props: { data } });
    expect(shown(view.getByRole("alert"))).toBe("That is not a valid id.");
  },
);

it("shows a condition, an admission and a letter on the same enquiry", async () => {
  const { component, data } = await pageFor(`enquiry?patient=${personId}`);
  const date = "2026-01-01T12:00:00Z";
  const enquiry = {
    ...data.enquiry,
    suspected_conditions: [
      {
        id: "s",
        condition: "cancer",
        subtype: "local",
        subtype_name: "Local subtype",
        suspected_on: "2026-01-02",
        days_waited: 10,
        target_status: "within",
        target_days: 28,
      },
    ],
    admissions: [{ id: "a", admitted_at: date }],
    letters: [{ id: "l", created_at: date, channel: "sms", status: "sent" }],
  };
  const view = render(component, { props: { data: { ...data, enquiry } } });
  expect(view.container.textContent).toContain("Cancer (Local subtype)");
  expect(view.container.textContent).toContain("Within 28 days");
  expect(view.container.textContent).toContain("SMS, Sent");
});

it("offers management controls on a shared view owned by the reader", async () => {
  const { component, data } = await pageFor("work?queue=booking");
  const saved = { ...data.savedViews[0], created_by: data.me };
  const view = render(component, {
    props: { data: { ...data, saved, savedViews: [saved] }, form: { done: "work.done.saved" } },
  });
  expect(view.container.textContent).toContain("The view is saved");
  expect(view.container.querySelector('form[action*="unshareView"] input')?.getAttribute("value")).toBe(saved.id);
  expect(view.container.querySelector('form[action*="deleteView"]')).not.toBeNull();
  await view.rerender({
    data: { ...data, savedViews: [], items: [], reminders: { overdue: [], due_today: [] } },
    form: { messageKey: "work.error" },
  });
  expect(shown(view.getByTestId("saved-none"))).toBe("No saved views yet. Save what is shown to come back to it.");
  expect(shown(view.getByTestId("reminders-none"))).toBe("Nothing of yours is due today.");
  expect(shown(view.getByTestId("work-none"))).toBe("Nothing to show here.");
  expect(shown(view.getByRole("alert"))).toBe("That could not be done. Try again.");
});

// FND-184: a saved view is the one shown, before and after an action.
it("marks no built-in view as current beside a saved one, and keeps it in every form's address", async () => {
  const { component, data } = await pageFor("work?view=all&queue=booking");
  const plain = render(component, { props: { data: { ...data, saved: null }, form: null } });
  const actions = (c: Element) =>
    [...c.querySelectorAll("form[method=POST]")].map((f) => f.getAttribute("action")!.replace(/&\/\w+$/, ""));
  expect(plain.container.querySelectorAll("main [aria-current], [aria-current]").length).toBeGreaterThan(0);
  expect(actions(plain.container).length).toBeGreaterThan(1);
  for (const at of actions(plain.container)) {
    expect(new URLSearchParams(at).get("view")).toBe("all");
    expect(new URLSearchParams(at).get("queue")).toBe("booking");
  }
  plain.unmount();
  const saved = { ...data.savedViews[0], created_by: data.me };
  const view = render(component, { props: { data: { ...data, saved, savedViews: [saved] }, form: null } });
  const current = [...view.container.querySelectorAll("[aria-current]")].map((e) => e.textContent);
  expect(current).toHaveLength(1);
  expect(current[0]).toContain(saved.name);
  // All but the one that deletes the view, after which there is none to show.
  const kept = actions(view.container).filter((a) => a !== "?/deleteView");
  expect(new Set(kept)).toEqual(new Set([`?saved=${saved.id}`]));
});

// FND-186: the person, not the service that spoke for them.
it("shows who made a change by name in the history", async () => {
  const { component, data } = await pageFor("history?patient=" + personId);
  const row = { ...(data.rows as object[])[0], by: "svc:pas-ui for Alex Jones" };
  const view = render(component, { props: { data: { ...data, rows: [row] } } });
  expect(view.container.textContent).toContain("Alex Jones");
  expect(view.container.textContent).not.toContain("svc:");
});

it("an acknowledged alert names the administrator and can no longer be acknowledged", async () => {
  const { component, data } = await pageFor("tolerances", "admin");
  const alerts = [{ ...data.alerts[0], acknowledged_by: "Alex" }];
  const view = render(component, { props: { data: { ...data, alerts }, form: { acknowledged: true } } });
  expect(view.container.querySelector("[data-alerts]")?.textContent).toContain("Alex");
  expect(view.container.querySelector('form[action*="acknowledge"]')).toBeNull();
  await view.rerender({
    data: { ...data, alerts: [], status: { ...data.status, readings: [] } },
    form: { messageKey: "tol.alerts.error" },
  });
  expect(view.container.textContent).toContain("No open alerts");
  expect(shown(view.getByRole("alert"))).toBe("The alert could not be acknowledged.");
});

it("a wait check reports success or refusal and shows the previous check", async () => {
  const { component, data } = await pageFor("waits");
  const due = [{ ...data.due[0], last_check_at: "2026-01-01T12:00:00Z" }];
  const view = render(component, { props: { data: { ...data, due }, form: { asked: true } } });
  expect(shown(view.getByRole("status"))).toBe("Recorded that you asked.");
  expect(shown(view.container.querySelector("tbody"))).toContain("orthopaedics311 Jan 2026");
  await view.rerender({ data: { ...data, due: [] }, form: { messageKey: "waits.error" } });
  expect(view.container.textContent).toContain("Nobody is due");
  expect(shown(view.getByRole("alert"))).toBe("That could not be recorded.");
});

it("preserves the older messages cursor in the patient link", async () => {
  const { component, data } = await pageFor("my/messages", "patient");
  const olderHref = "/my/messages?cursor=older";
  const view = render(component, { props: { data: { ...data, olderHref } } });
  expect(view.getByRole("link").getAttribute("href")).toBe(olderHref);
});

it("offers sign-in with a local return path", async () => {
  const { component, data } = await pageFor("signin?return=/work&error=idle", "");
  const view = render(component, { props: { data: { ...data, enabled: true } } });
  expect(view.getByRole("link").getAttribute("href")).toBe("/signin/oidc?return=%2Fwork");
  expect(shown(view.getByRole("alert"))).toBe("You were signed out because you were away for a while.");
});

it("distinguishes a pause from a failure to read it", async () => {
  const { component, data } = await pageFor("admin/reminders", "admin");
  const pause = { paused: true, paused_at: "2026-01-01T12:00:00Z", reason: "Incident", paused_by: "Alex" };
  const view = render(component, {
    props: { data: { ...data, pause }, form: { saved: true, id: data.templates[0]!.id } },
  });
  expect(view.container.textContent).toContain("Incident");
  expect(view.container.textContent).toContain("Alex");
  expect(view.getByRole("status").textContent).toContain("Saved");
  expect(view.container.querySelector('form[action="?/resume"]')).not.toBeNull();
  await view.rerender({
    data: { ...data, pause: null, templates: [] },
    form: { pauseForm: true, messageKey: "admin.pause.errorReason" },
  });
  expect(view.getAllByRole("alert")).toHaveLength(2);
  expect(view.container.textContent).toContain("No templates yet");
  expect(view.container.querySelector('form[action="?/resume"]')).toBeNull();
});

it("submits the original version and channel order and keeps a refused draft", async ({ onTestFinished }) => {
  // jsdom has dialog elements but no modal methods. Playwright checks real focus and dismissal.
  const dialog = HTMLDialogElement.prototype;
  const showModal = dialog.showModal;
  const close = dialog.close;
  onTestFinished(() => {
    dialog.showModal = showModal;
    dialog.close = close;
  });
  dialog.showModal = function () {
    this.open = true;
  };
  dialog.close = function () {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
  const { component, data } = await pageFor("admin/reminders", "admin");
  const view = render(component, { props: { data, form: null } });
  await fireEvent.click(view.getByRole("button", { name: /^Edit / }));
  const subject = view.getByLabelText("Subject");
  await fireEvent.input(subject, { target: { value: "New subject" } });
  await fireEvent.click(view.getByLabelText("Active"));
  const send = vi
    .spyOn(globalThis, "fetch")
    .mockResolvedValueOnce(Response.json({ type: "failure", status: 400 }))
    .mockRejectedValueOnce(new Error("offline"));
  try {
    const save = view.getByRole("button", { name: "Save" });
    await fireEvent.click(save);
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain("did not accept"));
    const body = send.mock.calls[0]![1]?.body as FormData;
    expect(body.has("active")).toBe(false);
    expect(body.get("subject")).toBe("New subject");
    expect(body.get("updated_at")).toBe(data.templates[0]!.updated_at);
    expect(body.getAll("channels")).toEqual(data.templates[0]!.channels);
    await fireEvent.click(save);
    await waitFor(() => expect(send).toHaveBeenCalledTimes(2));
    expect((subject as HTMLInputElement).value).toBe("New subject");
    await fireEvent.click(view.getByRole("button", { name: "Cancel" }));
  } finally {
    send.mockRestore();
  }
});
