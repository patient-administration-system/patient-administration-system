// DTAC-12, WCAG 2.1.1: the appointments calendar and the waitlist board are grids, worked with the arrow keys
// (the WAI-ARIA grid pattern the Lily components implement). The Tab walk in `signed-in-keyboard.spec.ts` stops
// on each grid once; these tests show the keys inside it do what a keyboard user expects, in both directions
// of text. Dates are worked out from the cell that has the focus, so the tests do not depend on today's date.
import { expect, test, type Page } from "@playwright/test";
import { keycloakLogin } from "./support/login";

/** `YYYY-MM-DD` plus `days`, as the calendar's `data-date` writes it. */
function plusDays(date: string, days: number): string {
  const d = new Date(`${date}T12:00:00Z`);
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
}

/** The day of the week, Monday 1 to Sunday 7. */
const weekday = (date: string) => new Date(`${date}T12:00:00Z`).getUTCDay() || 7;

async function focusedDate(page: Page): Promise<string> {
  return (await page.evaluate(() => document.activeElement?.getAttribute("data-date"))) ?? "";
}

/** One cell of a grid takes the Tab key at a time (a roving tab stop), whichever cell has the focus. */
async function oneTabStop(page: Page): Promise<number> {
  return page.locator("[role=grid] [tabindex='0']").count();
}

for (const [locale, forward] of [
  ["en-001", "ArrowRight"],
  ["ar-001", "ArrowLeft"],
] as const) {
  test(`the calendar's arrow keys move by day and week, ${locale}`, async ({ page }) => {
    await keycloakLogin(page, "admin");
    await page.goto(`/${locale}/appointments`);
    await page.waitForLoadState("networkidle");
    await page.locator("[role=grid] [tabindex='0']").focus();
    const start = await focusedDate(page);
    expect(start).toMatch(/^\d{4}-\d{2}-\d{2}$/);

    // The arrow that points along the reading direction is the next day; in Arabic that is the left one.
    await page.keyboard.press(forward);
    expect(await focusedDate(page)).toBe(plusDays(start, 1));
    await page.keyboard.press(forward === "ArrowRight" ? "ArrowLeft" : "ArrowRight");
    expect(await focusedDate(page)).toBe(start);
    await page.keyboard.press("ArrowDown");
    expect(await focusedDate(page)).toBe(plusDays(start, 7));
    await page.keyboard.press("ArrowUp");
    expect(await focusedDate(page)).toBe(start);

    // Home and End: the first and last day of that week (weeks start on Monday).
    await page.keyboard.press("Home");
    expect(weekday(await focusedDate(page))).toBe(1);
    await page.keyboard.press("End");
    expect(weekday(await focusedDate(page))).toBe(7);

    // Page Down: the same day of the next month, and the calendar follows it.
    const sunday = await focusedDate(page);
    await page.keyboard.press("PageDown");
    const next = await focusedDate(page);
    // A 29th to 31st may not exist next month: the calendar stops at its last day, so only the month is checked.
    if (Number(sunday.slice(8)) <= 28) expect(next.slice(8)).toBe(sunday.slice(8));
    expect(next.slice(0, 7)).toBe(plusDays(`${sunday.slice(0, 7)}-28`, 7).slice(0, 7));
    expect(await oneTabStop(page)).toBe(1);
  });
}

test("the waitlist board's arrow keys move between cards and columns, and stop at the edge", async ({ page }) => {
  await keycloakLogin(page, "admin");
  await page.goto("/en-001/waitlist");
  await page.waitForLoadState("networkidle");
  const urgent = page.locator("td[data-card-id='66666666-6666-6666-6666-666666666666']");
  await urgent.focus();
  await expect(urgent).toBeFocused();
  const col = () => page.evaluate(() => Number(document.activeElement?.getAttribute("data-col") ?? -1));

  // Right goes to a later column and Left comes back to the same card.
  await page.keyboard.press("ArrowRight");
  expect(await col()).toBeGreaterThan(0);
  await page.keyboard.press("ArrowLeft");
  await expect(urgent).toBeFocused();

  // Up from the first card stays on it. The headings do nothing, so the keys do not reach them: until the Lily board
  // 0.8.5 they did, because the table inside the board handled each key a second time.
  await page.keyboard.press("ArrowUp");
  await expect(urgent).toBeFocused();
  expect(await oneTabStop(page)).toBe(1);
});
