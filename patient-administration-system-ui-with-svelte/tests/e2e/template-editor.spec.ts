// FR-6: an administrator edits a message template in Lily's record editor. Against the mock API, which keeps the
// template and refuses a save with an old version (412), as the real one does (OFH-11).
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { keycloakLogin } from "./support/login";
import { AXE_TAGS } from "./support/a11y-routes";
import { MOCK_URL } from "./support/ports";

test.describe.configure({ mode: "serial" });

test.beforeEach(async ({ page, request }) => {
  await request.get(`${MOCK_URL}/__templates/reset`);
  await keycloakLogin(page, "admin");
  await page.goto("/en-001/admin/reminders");
});

test.afterAll(async ({ request }) => {
  await request.get(`${MOCK_URL}/__templates/reset`);
});

const editButton = (page: Page) => page.getByRole("button", { name: /^Edit / });
const dialog = (page: Page) => page.getByRole("dialog");

/** Every save the page sends. */
function saves(page: Page): string[] {
  const sent: string[] = [];
  page.on("request", (r) => {
    if (r.method() === "POST" && r.url().includes("/admin/reminders")) sent.push(r.postData() ?? "");
  });
  return sent;
}

test("a template is edited and saved, and the change is there after a reload", async ({ page }) => {
  await editButton(page).click();
  await dialog(page).getByLabel("Subject", { exact: true }).fill("Your clinic appointment");
  await dialog(page)
    .getByLabel("Message", { exact: true })
    .fill("Hello {{ patient.name.given }}, see you on {{ appointment.when }}.");
  await dialog(page).getByLabel("Email").check();
  await dialog(page).getByLabel("Active").uncheck();
  await dialog(page).getByRole("button", { name: "Save" }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByRole("status")).toContainText(/saved/i);

  // A reload reads it back from the API, not from what the browser still holds.
  await page.reload();
  const shown = page.locator("section.template");
  await expect(shown).toContainText("Your clinic appointment");
  await expect(shown).toContainText("Hello {{ patient.name.given }}, see you on {{ appointment.when }}.");
  await expect(shown.getByRole("listitem").filter({ hasText: "Email" })).toHaveCount(1);
  await expect(shown.getByRole("listitem").filter({ hasText: "WhatsApp" })).toHaveCount(1);
  await expect(shown).toContainText("Not active");
});

test("cancelling, closing or saving with no change sends nothing, and focus returns to the button", async ({
  page,
}) => {
  const sent = saves(page);
  const before = await page.locator("section.template dl").innerText();
  const ways = [
    () => dialog(page).getByRole("button", { name: "Cancel" }).click(),
    () => dialog(page).getByRole("button", { name: "Close" }).click(),
    () => page.keyboard.press("Escape"),
  ];
  for (const leave of ways) {
    await editButton(page).click();
    await expect(dialog(page).getByLabel("Subject", { exact: true })).toBeFocused();
    // What was typed and dropped last time is not offered again.
    await expect(dialog(page).getByLabel("Subject", { exact: true })).toHaveValue("Appointment reminder");
    await dialog(page).getByLabel("Subject", { exact: true }).fill("Dropped");
    await leave();
    await expect(dialog(page)).toHaveCount(0);
    await expect(editButton(page)).toBeFocused();
  }
  await editButton(page).click();
  await dialog(page).getByRole("button", { name: "Save" }).click();
  await expect(dialog(page)).toHaveCount(0);
  expect(await page.locator("section.template dl").innerText()).toBe(before);
  expect(sent).toEqual([]);
});

test("an empty subject or no channel is refused beside the field, and nothing is sent", async ({ page }) => {
  const sent = saves(page);
  await editButton(page).click();
  const subject = dialog(page).getByLabel("Subject", { exact: true });
  await subject.fill("   ");
  for (const box of await dialog(page).getByRole("group", { name: "Channels" }).getByRole("checkbox").all())
    await box.uncheck();
  await dialog(page).getByRole("button", { name: "Save" }).click();
  await expect(subject).toBeFocused();
  await expect(subject).toHaveAttribute("aria-invalid", "true");
  await expect(dialog(page).getByText("Subject and message are required.")).toBeVisible();
  await expect(dialog(page).getByText("Choose at least one channel.")).toBeVisible();
  expect(sent).toEqual([]);
});

test("a change someone else made meanwhile is not overwritten, and what was typed is kept", async ({
  page,
  context,
}) => {
  await editButton(page).click();
  await dialog(page).getByLabel("Subject", { exact: true }).fill("Mine");

  // The same template is saved from another window while this editor is open.
  const other = await context.newPage();
  await other.goto("/en-001/admin/reminders");
  await editButton(other).click();
  await dialog(other).getByLabel("Subject", { exact: true }).fill("Theirs");
  await dialog(other).getByRole("button", { name: "Save" }).click();
  await expect(dialog(other)).toHaveCount(0);

  await dialog(page).getByRole("button", { name: "Save" }).click();
  await expect(dialog(page).getByRole("alert")).toHaveText("The server did not accept the change.");
  await expect(dialog(page).getByLabel("Subject", { exact: true })).toHaveValue("Mine");
  await page.reload();
  await expect(page.locator("section.template")).toContainText("Theirs");
});

test("channels nobody changed go back in the order they were stored", async ({ page, request }) => {
  await request.get(`${MOCK_URL}/__templates/reset?channels=print,sms,whatsapp`);
  await page.reload();
  const inOrder = ["Postal letter", "SMS", "WhatsApp"];
  await expect(page.locator("section.template").getByRole("listitem")).toHaveText(inOrder);
  await editButton(page).click();
  await dialog(page).getByLabel("Subject", { exact: true }).fill("Only the subject");
  await dialog(page).getByRole("button", { name: "Save" }).click();
  await expect(dialog(page)).toHaveCount(0);
  await page.reload();
  await expect(page.locator("section.template")).toContainText("Only the subject");
  await expect(page.locator("section.template").getByRole("listitem")).toHaveText(inOrder);
});

for (const colorScheme of ["light", "dark"] as const) {
  for (const width of [1280, 320]) {
    test(`the open editor passes the accessibility checks and fits (${colorScheme}, ${width}px)`, async ({ page }) => {
      await page.emulateMedia({ colorScheme });
      await page.setViewportSize({ width, height: 800 });
      await editButton(page).click();
      // With its errors showing, which have colours of their own.
      await dialog(page).getByLabel("Subject", { exact: true }).fill("");
      await dialog(page).getByRole("button", { name: "Save" }).click();
      await expect(dialog(page).getByText("Subject and message are required.")).toBeVisible();
      const results = await new AxeBuilder({ page }).include("dialog").withTags(AXE_TAGS).analyze();
      expect(results.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`)).toEqual(
        [],
      );
      expect(await dialog(page).evaluate((d) => d.scrollWidth <= d.clientWidth)).toBe(true);
    });
  }
}
