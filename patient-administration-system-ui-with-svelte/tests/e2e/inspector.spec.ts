// FR-244: the aggregates-only role (auditing, reporting, regulatory and legal returns) sees one page, the
// anonymous figures, and nothing else; the BFF tells the PAS to hold its calls to that role.
import { expect, test } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { keycloakLogin } from "./support/login";
import { MOCK_URL } from "./support/ports";

const serious = async (page: import("@playwright/test").Page) =>
  (
    await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze()
  ).violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => v.id);

test("the inspector lands on the anonymous figures, and a small group shows as withheld, not as a number", async ({
  page,
}) => {
  await keycloakLogin(page, "inspector");
  await page.goto("/en-001/");
  await expect(page).toHaveURL(/\/en-001\/inspector/);
  await expect(page.getByRole("heading", { name: "Anonymous figures", level: 1 })).toBeVisible();
  // The only link in the main navigation is this page.
  await expect(page.getByRole("navigation", { name: /main/i }).getByRole("link")).toHaveText(["Anonymous figures"]);
  // Placeholders are bidi-isolated (FSI … PDI), so the numbers are checked apart from the words.
  const summary = page.getByTestId("summary");
  await expect(summary).toContainText("1,234");
  await expect(summary).toContainText("appointments in the period.");
  await expect(summary).toContainText("groups withheld.");
  const rows = page.locator("tbody tr");
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(0)).toContainText("Completed");
  await expect(rows.nth(0)).toContainText("1,100");
  await expect(rows.nth(2)).toHaveAttribute("data-suppressed", "true");
  await expect(rows.nth(2)).toContainText("Withheld");
  expect(await serious(page)).toEqual([]);
});

test("a total that is itself a small group is withheld, not shown as a number or as null", async ({ page }) => {
  await keycloakLogin(page, "inspector");
  await page.goto("/en-001/inspector?report=outcomes&days=7");
  await expect(page.locator("tbody tr")).toHaveCount(1);
  await expect(page.locator("tbody tr")).toContainText("Withheld");
  const summary = page.getByTestId("summary");
  await expect(summary).toContainText("–");
  await expect(summary).not.toContainText(/null|NaN/);
  expect(await serious(page)).toEqual([]);
});

test("the refill report, split two ways, as percentages", async ({ page }) => {
  await keycloakLogin(page, "inspector");
  await page.goto("/en-001/inspector");
  await page.getByRole("link", { name: "Released appointments that were refilled" }).click();
  await page.getByRole("checkbox", { name: "Specialty" }).check();
  await page.getByRole("button", { name: "Show" }).click();
  await expect(page.getByRole("columnheader", { name: "Notice period" })).toBeVisible();
  await expect(page.getByRole("columnheader", { name: "Specialty" })).toBeVisible();
  await expect(page.locator("tbody tr").nth(0)).toContainText("75%");
  await expect(page.getByTestId("summary")).toContainText("Overall refill rate:");
  await expect(page.getByTestId("summary")).toContainText("60%");
});

test("every call the page makes carries the role, so the PAS holds it to the aggregates", async ({ page, request }) => {
  await keycloakLogin(page, "inspector");
  const before = ((await (await request.get(`${MOCK_URL}/__actors`)).json()) as unknown[]).length;
  await page.goto("/en-001/inspector?report=refills");
  await expect(page.locator("tbody tr")).toHaveCount(3);
  const calls = ((await (await request.get(`${MOCK_URL}/__actors`)).json()) as { path: string; role: unknown }[]).slice(
    before,
  );
  expect(calls.length).toBeGreaterThan(0);
  for (const c of calls) {
    expect(c.path).toMatch(/^\/api\/analytics\/(appointment-outcomes|refill-rates)$/);
    expect(c.role).toBe("aggregates-only");
  }
});

test("the inspector is refused every staff and patient page", async ({ page }) => {
  await keycloakLogin(page, "inspector");
  for (const path of ["/home", "/patients?q=ada", "/appointments", "/admin/reminders", "/my/appointments"]) {
    const res = await page.goto(`/en-001${path}`);
    expect(res?.status(), path).toBe(403);
  }
});

test("staff cannot open the inspector's page, and it reads in Welsh and Arabic", async ({ page, browser }) => {
  await keycloakLogin(page, "admin");
  expect((await page.goto("/en-001/inspector"))?.status()).toBe(403);
  const context = await browser.newContext();
  const other = await context.newPage();
  await keycloakLogin(other, "inspector");
  for (const l of ["cy-001", "ar-001"]) {
    await other.goto(`/${l}/inspector`);
    await expect(other.locator("tbody tr")).toHaveCount(3);
    expect(await serious(other)).toEqual([]);
  }
  await context.close();
});
