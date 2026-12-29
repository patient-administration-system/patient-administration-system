// FR-10: staff see appointments on the calendar in the view it opens in, not only in the agenda. The Lily calendar draws no
// events in its month, four-week and week grids unless the page draws them.
import { expect, test } from "./support/test";
import AxeBuilder from "@axe-core/playwright";
import { keycloakLogin } from "./support/login";

// The mock creates tomorrow's Knee review at 09:00 UTC; format it in the clinic zone (GMT = 09:00, BST = 10:00).
const kneeReviewTitle = () => {
  const d = new Date(Date.now() + 86_400_000);
  d.setUTCHours(9, 0, 0, 0);
  const hhmm = new Intl.DateTimeFormat("en-GB", {
    timeZone: process.env.PAS_TIMEZONE || "Europe/London",
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
  }).format(d);
  return `${hhmm} Knee review`;
};

test("the month view shows each appointment with its status, and passes axe", async ({ page }) => {
  await keycloakLogin(page, "admin");
  await page.goto("/en-001/appointments");
  await page.waitForLoadState("networkidle");
  // The mock's two appointments are one and three days away, so a month's last days may put them on the next page.
  const month = page.getByRole("gridcell").filter({ hasText: kneeReviewTitle() });
  if ((await month.count()) === 0) await page.getByRole("button", { name: /^Next\b/ }).click();
  await expect(month).toContainText("Booked");
  for (const name of ["Four weeks", "Month"]) {
    await page.getByRole("button", { name, exact: true }).click();
    await expect(page.getByRole("gridcell").filter({ hasText: "Knee review" }).first()).toBeVisible();
  }
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(results.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id)).toEqual(
    [],
  );
});

test("the agenda still lists an appointment with its fields", async ({ page }) => {
  await keycloakLogin(page, "admin");
  await page.goto("/en-001/appointments");
  await page.waitForLoadState("networkidle");
  await page.getByRole("button", { name: "Agenda" }).click();
  // On the last day of a month, tomorrow's appointment falls in the next month.
  const row = page.getByText(kneeReviewTitle()).first();
  if ((await row.count()) === 0) await page.getByRole("button", { name: /^Next\b/ }).click();
  await expect(row).toBeVisible();
  await expect(page.getByText("Reasonable adjustments")).toHaveCount(1);
});

test("the schedule and the agenda say in words that a visit was cancelled or missed (FND-36)", async ({ page }) => {
  await keycloakLogin(page, "admin");
  await page.goto("/en-001/schedule");
  const chart = page.locator(".chart-scroll");
  await expect(chart).toContainText("Hip review – Cancelled");
  await expect(chart).toContainText("Eye test – Did not attend");
  await expect(chart).not.toContainText("Knee review –");
  await page.goto("/en-001/appointments");
  await page.waitForLoadState("networkidle");
  await page.getByRole("button", { name: "Agenda" }).click();
  // Hip review is 3 days away, so on the last 3 days of a month it falls on the next month's page.
  const hip = page.getByText("Hip review – Cancelled").first();
  if ((await hip.count()) === 0) await page.getByRole("button", { name: /^Next\b/ }).click();
  await expect(hip).toBeVisible();
});

test("the schedule still renders the 28-day grid when empty", async ({ page, request }) => {
  const mockOrigin = `http://127.0.0.1:${process.env.MOCK_PORT ?? 4181}`;
  await keycloakLogin(page, "admin");
  await request.get(`${mockOrigin}/__empty-appointments?on=true`);
  try {
    await page.goto("/en-001/schedule");
    await expect(page.getByText("No appointments are booked in the next four weeks.")).toBeVisible();
    // 1 task column header + 28 day headers across the next four weeks.
    await expect(page.locator(".chart-scroll thead th")).toHaveCount(29);
  } finally {
    await request.get(`${mockOrigin}/__empty-appointments?on=false`);
  }
});
