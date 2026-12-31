// The appointments page's agenda shows one month. The mock's appointments are a day or a few days ahead, so near
// the end of a month they are on the next month's page.
import type { Locator, Page } from "@playwright/test";

/** Open the agenda at the month that shows `row`: this one, or else the next. */
export async function openAgendaAt(page: Page, row: Locator): Promise<void> {
  await page.getByRole("button", { name: "Agenda" }).click();
  const here = await row
    .first()
    .waitFor({ state: "visible", timeout: 2_000 })
    .then(() => true)
    .catch(() => false);
  if (!here) await page.getByRole("button", { name: /^Next\b/ }).click();
}
