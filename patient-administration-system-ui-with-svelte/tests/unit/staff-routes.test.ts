// @vitest-environment node
// Exercise the route's guards and API calls together. Only the PAS itself is a stand-in.
import { expect, it, vi } from "vitest";

vi.mock("$app/env/private", () => ({
  PAS_API_URL: "http://pas.test",
  PAS_API_TOKEN: "service",
  PAS_API_TOKEN_FILE: "",
  PAS_TIMEZONE: "Europe/London",
}));
const work = await import("../../src/routes/work/+page.server.js");
const tolerances = await import("../../src/routes/tolerances/+page.server.js");
const id = "3f2c1a9e-0000-4000-8000-000000000001";

type PathOnly<P> = P extends `${infer Route}?${string}` ? Route : P;
type EventFor<P extends string> = import("@sveltejs/kit").ServerLoadEvent<
  Record<string, never>,
  import("../../src/routes/$types.js").LayoutServerData,
  PathOnly<P> & import("$app/types").RouteId
>;

function event<P extends string>(path: P, role: string, fields: Record<string, string> = {}) {
  const url = new URL(path, "http://ui.test");
  const request = new Request(url, { method: "POST", body: new URLSearchParams(fields) });
  const locals = { locale: "en-001", oidc: { user: { sub: "actor", name: "Alex", roles: [role] } } };
  const fetch = vi.fn(async (input: string, _init?: RequestInit) => {
    if (input.includes("/tolerances/status?"))
      return Response.json({ data: { readings: [], by_service: [], by_ward: [] } });
    if (input.endsWith("/work-items/reminders")) return Response.json({ data: { overdue: [], due_today: [] } });
    const data = input.endsWith("/work-views") ? [{ id }] : [];
    return Response.json({ data });
  });
  return { fetch, args: { url, request, locals, fetch } as unknown as EventFor<P> };
}

it.each([
  [id, "/api/work-views/" + id + "/items"],
  ["removed", "/api/work-items?queue=booking&owner=none"],
])("uses a saved view only when it is among my views (%s)", async (saved, expected) => {
  const { args, fetch } = event(`/work?view=unassigned&queue=booking&saved=${saved}`, "staff");
  const data = await work.load(args);
  expect(data).toMatchObject({ saved: saved === id ? { id } : null, me: "actor" });
  expect(fetch.mock.calls.map(([url]) => url)).toEqual([
    "http://pas.test/api/work-views",
    "http://pas.test" + expected,
    "http://pas.test/api/work-items/reminders",
  ]);
  // FND-185: the API lists what is shared with the person's roles, so it is told them.
  for (const [, init] of fetch.mock.calls)
    expect(new Headers(init?.headers).get("x-on-behalf-of-roles")).toBe("role=staff");
});

it("refuses an unknown work queue before taking an item", async () => {
  const { args, fetch } = event("/work", "staff", { queue: "unknown" });
  expect(await work.actions.next!(args)).toMatchObject({ status: 400 });
  expect(fetch).not.toHaveBeenCalled();
});

it("allows staff to read alerts and refuses their acknowledgement before reaching PAS", async () => {
  const { args, fetch } = event("/tolerances?days=8", "staff", { alert: id });
  expect(await tolerances.load(args)).toMatchObject({ canAcknowledge: false, days: 30 });
  fetch.mockClear();
  await expect(tolerances.actions.acknowledge!(args)).rejects.toMatchObject({ status: 403 });
  expect(fetch).not.toHaveBeenCalled();
});

it("records the signed-in administrator when acknowledging an alert", async () => {
  const { args, fetch } = event("/tolerances?days=7", "admin", { alert: id, acknowledged_by: "someone else" });
  expect(await tolerances.load(args)).toMatchObject({ canAcknowledge: true, days: 7 });
  expect(await tolerances.actions.acknowledge!(args)).toEqual({ id, acknowledged: true });
  expect(fetch.mock.calls.at(-1)).toMatchObject([
    "http://pas.test/api/tolerance-alerts/" + id + "/acknowledge",
    { method: "POST", body: JSON.stringify({ acknowledged_by: "Alex" }) },
  ]);
});

const waits = await import("../../src/routes/waits/+page.server.js");
const reminders = await import("../../src/routes/admin/reminders/+page.server.js");

it.each([
  ["claim", { item: id }, "POST", "work-items/" + id + "/claim", undefined],
  ["release", { item: id }, "POST", "work-items/" + id + "/release", undefined],
  ["next", { queue: "validation" }, "POST", "work-queues/validation/next", undefined],
  [
    "saveView",
    { name: "  Team ", view: "overdue", queue: "booking" },
    "POST",
    "work-views",
    { name: "Team", queue: "booking", overdue: true, owner: null },
  ],
  ["shareView", { saved: id, role: " booking " }, "PUT", "work-views/" + id + "/share", { role: "booking" }],
  ["unshareView", { saved: id }, "PUT", "work-views/" + id + "/share", { role: null }],
  ["deleteView", { saved: id }, "DELETE", "work-views/" + id, undefined],
] as const)("work action %s submits the selected view or item", async (action, fields, method, path, body) => {
  const { args, fetch } = event("/work", "staff", fields);
  expect(await work.actions[action]!(args)).toMatchObject({ done: expect.stringMatching(/^work\.done/) });
  const [url, init] = fetch.mock.calls[0]!;
  expect(url).toBe("http://pas.test/api/" + path);
  expect(init?.method).toBe(method);
  expect(init?.body ? JSON.parse(String(init.body)) : undefined).toEqual(body);
  const empty = event("/work", "staff");
  expect(await work.actions[action]!(empty.args)).toMatchObject({ status: 400 });
  expect(empty.fetch).not.toHaveBeenCalled();
});

it("uses the signed-in staff name for a long wait check", async () => {
  const { args, fetch } = event("/waits", "staff", { pathway: id, asked_by: "someone else" });
  expect(await waits.actions.ask!(args)).toEqual({ pathway: id, asked: true });
  expect(fetch.mock.calls[0]).toMatchObject([
    "http://pas.test/api/pathways/" + id + "/still-needed-checks",
    { method: "POST", body: JSON.stringify({ asked_by: "Alex" }) },
  ]);
});

it("only an administrator with a reason can pause messages", async () => {
  const pause = (role: string, reason: string) =>
    reminders.actions.pause!(event("/admin/reminders", role, { reason }).args);
  await expect(pause("staff", "incident")).rejects.toMatchObject({ status: 403 });
  for (const n of [0, 500, 501]) {
    const response = await pause("admin", "x".repeat(n));
    expect(response).toMatchObject(n === 500 ? { paused: true } : { status: 400 });
  }
  const { args, fetch } = event("/admin/reminders", "admin");
  expect(await reminders.actions.resume!(args)).toMatchObject({ resumed: true });
  expect(fetch.mock.calls[0]?.[1]?.method).toBe("DELETE");
});

it("keeps the template version the administrator saw, even if a newer one exists", async () => {
  const { args, fetch } = event("/admin/reminders", "admin", {
    id,
    subject: "New",
    body_tera: "Text",
    channels: "sms",
    updated_at: "previous",
  });
  fetch.mockResolvedValueOnce(Response.json({ data: [{ id, updated_at: "current" }] }));
  expect(await reminders.actions.save!(args)).toEqual({ id, saved: true });
  const [url, init] = fetch.mock.calls[1]!;
  expect(url).toBe("http://pas.test/api/letter-templates/" + id);
  expect(new Headers(init?.headers).get("if-match")).toContain("previous");
});

it("keeps a booked appointment visible if both optional support lookups fail", async () => {
  const { load } = await import("../../src/routes/appointments/+page.server.js");
  const { args, fetch } = event("/appointments", "staff");
  const appointment = { id, status: "booked", start_datetime: new Date(Date.now() + 3600000).toISOString() };
  fetch.mockResolvedValueOnce(Response.json({ data: [appointment] })).mockRejectedValue(new Error("offline"));
  expect(await load(args)).toMatchObject({
    appointments: [appointment],
    adjustments: [],
    noshow: [],
    incompleteSupport: true,
  });
  expect(fetch).toHaveBeenCalledTimes(3);
});

it("reports unknown messaging status and keeps the templates if the status request fails", async () => {
  const { args, fetch } = event("/admin/reminders", "admin");
  fetch.mockResolvedValueOnce(Response.json({ data: [{ id }] })).mockRejectedValueOnce(new Error("offline"));
  expect(await reminders.load(args)).toMatchObject({ templates: [{ id }], pause: null });
});

it("retains support from successful batches and bounds requests", async () => {
  const { load } = await import("../../src/routes/appointments/+page.server.js");
  const { args, fetch } = event("/appointments", "staff");
  const appointments = Array.from({ length: 501 }, (_, i) => ({
    id: String(i),
    status: "booked",
    start_datetime: new Date(Date.now() + 3600000).toISOString(),
  }));
  let pending = 0;
  let peak = 0;
  const item = { appointment_id: "0" };
  fetch.mockResolvedValueOnce(Response.json({ data: appointments })).mockImplementation(async (url) => {
    peak = Math.max(peak, ++pending);
    await Promise.resolve();
    pending--;
    if (String(url).endsWith("ids=500")) throw new Error("offline");
    return Response.json({ data: String(url).includes("noshow") ? { items: [item] } : [item] });
  });
  expect(await load(args)).toMatchObject({ adjustments: [item], noshow: [item], incompleteSupport: true });
  expect(peak).toBeLessThanOrEqual(2);
  expect(fetch).toHaveBeenCalledTimes(5);
});
