// Chaos testing for the UI: the PAS API misbehaves on purpose (errors that leak internals, garbage, HTML from a
// proxy, empty bodies, the wrong JSON shape, null), and every staff page must still answer with a clear error
// page: no stack trace, no SQL, no secret, no uncaught exception in the browser, no hang. When the API recovers,
// so do the pages. A random mode picks a fault per request from a seed (`CHAOS_SEED`, default 1) so a failing run
// can be repeated.
import { randomBytes } from "node:crypto";
import { expect, test } from "./support/test";
import { keycloakLogin } from "./support/login";
import { MOCK_URL } from "./support/ports";

const STAFF_PAGES = [
  "/appointments",
  "/waitlist",
  "/schedule",
  "/patients?q=ada",
  "/history?appointment=44444444-4444-4444-4444-444444444444",
  "/waits",
  "/tolerances",
  "/work",
  "/admin/reminders",
  "/home",
  "/suspicions",
  "/enquiry?patient=00000000-0000-0000-0000-000000000000",
  "/wards?ward=77777777-7777-7777-7777-777777777777",
];
// Every page lives in one of these lists; `tests/unit/error-page-coverage.test.ts` reads them and fails
// on a page that is in none.
const PATIENT_PAGES = ["/my/appointments", "/my/messages"];
// The aggregates-only role's one page (FR-244).
const INSPECTOR_PAGES = ["/inspector", "/inspector?report=refills"];
// Public: no sign-in. `[token]` is replaced by a fresh link token (the mock accepts any 64 hex digits).
const PUBLIC_PAGES = ["/signin", "/privacy", "/r/[token]", "/o/[token]"];
const MODES = ["500", "garbage", "html", "empty", "wrongshape", "null"];
const LEAKS = [
  "hunter2",
  "panicked",
  "src/db",
  "SqlxError",
  "PgDatabaseError",
  "TypeError",
  "ReferenceError",
  "at async",
  "node_modules",
  "/Users/",
];

async function setChaos(request: import("@playwright/test").APIRequestContext, mode: string, seed = 1) {
  await request.get(`${MOCK_URL}/__chaos?mode=${mode}&seed=${seed}`);
}

/** The page about the fault, with its status, and not the page's own heading over nothing (FND-244). */
async function expectErrorPage(
  page: import("@playwright/test").Page,
  res: { status(): number } | null,
  what: string,
  status: 403 | 502 = 502,
) {
  const said = {
    403: "You do not have access to this page.",
    502: "A service this page depends on is not available.",
  };
  expect(res?.status(), what).toBe(status);
  await expect(page.getByRole("heading", { level: 1 }), what).toHaveText(`Error ${status}`);
  await expect(page.getByText(said[status]), what).toBeVisible();
}

test.afterEach(async ({ request }) => {
  await setChaos(request, "off");
});

for (const mode of MODES) {
  test(`with the API answering "${mode}", every staff page fails cleanly and recovers`, async ({ page, request }) => {
    test.setTimeout(120_000);
    const uncaught: string[] = [];
    page.on("pageerror", (e) => uncaught.push(e.message));
    await keycloakLogin(page, "admin");
    for (const path of STAFF_PAGES) {
      await setChaos(request, mode);
      const res = await page.goto(`/en-001${path}`, { timeout: 20_000 });
      const html = await page.content();
      for (const leak of LEAKS) expect(html, `${path} (${mode}) leaks "${leak}"`).not.toContain(leak);
      // Every one of these pages asks the API for what it shows.
      await expectErrorPage(page, res, `${path} (${mode})`);
      await setChaos(request, "off");
    }
    // Recovered: the pages work again as soon as the API does.
    await page.goto("/en-001/waitlist");
    await expect(page.getByRole("heading", { name: "Waitlist" })).toBeVisible();
    expect(uncaught, "uncaught exceptions in the browser").toEqual([]);
  });
}

test("with the API failing at random, no page leaks, hangs or crashes (seeded)", async ({ page, request }) => {
  test.setTimeout(180_000);
  const seed = Number(process.env.CHAOS_SEED ?? 1) || 1;
  const uncaught: string[] = [];
  page.on("pageerror", (e) => uncaught.push(e.message));
  await keycloakLogin(page, "admin");
  await setChaos(request, "random", seed);
  for (let round = 0; round < 3; round++) {
    for (const path of STAFF_PAGES) {
      await page.goto(`/en-001${path}`, { timeout: 20_000 });
      const html = await page.content();
      for (const leak of LEAKS) expect(html, `seed ${seed}: ${path} leaks "${leak}"`).not.toContain(leak);
      await expect(page.getByRole("heading", { level: 1 }), `seed ${seed}: ${path} has no heading`).toBeVisible();
    }
  }
  expect(uncaught, `seed ${seed}: uncaught exceptions`).toEqual([]);
});

test("a patient's pages fail cleanly too", async ({ page, request }) => {
  await keycloakLogin(page, "patient");
  for (const mode of MODES) {
    await setChaos(request, mode);
    for (const path of PATIENT_PAGES) {
      const res = await page.goto(`/en-001${path}`, { timeout: 20_000 });
      const html = await page.content();
      for (const leak of LEAKS) expect(html, `${path} (${mode}) leaks "${leak}"`).not.toContain(leak);
      // The first question is whether staff have checked who this is, and a fault in that is a no (FR-124).
      await expectErrorPage(page, res, `${path} (${mode})`, 403);
    }
  }
});

test("the anonymous-figures page fails cleanly too", async ({ page, request }) => {
  await keycloakLogin(page, "inspector");
  for (const mode of MODES) {
    await setChaos(request, mode);
    for (const path of INSPECTOR_PAGES) {
      const res = await page.goto(`/en-001${path}`, { timeout: 20_000 });
      const html = await page.content();
      for (const leak of LEAKS) expect(html, `${path} (${mode}) leaks "${leak}"`).not.toContain(leak);
      await expectErrorPage(page, res, `${path} (${mode})`);
    }
  }
});

test("the public pages, sign-in and the two link pages, fail cleanly too", async ({ page, request }) => {
  test.setTimeout(120_000);
  const uncaught: string[] = [];
  page.on("pageerror", (e) => uncaught.push(e.message));
  for (const mode of [...MODES, "random"]) {
    await setChaos(request, mode);
    for (const route of PUBLIC_PAGES) {
      const path = route.replace("[token]", randomBytes(32).toString("hex"));
      await page.goto(`/en-001${path}`, { timeout: 20_000 });
      const html = await page.content();
      for (const leak of LEAKS) expect(html, `${route} (${mode}) leaks "${leak}"`).not.toContain(leak);
      await expect(page.getByRole("heading", { level: 1 }), `${route} (${mode}) has no heading`).toBeVisible();
    }
  }
  expect(uncaught, "uncaught exceptions in the browser").toEqual([]);
});
