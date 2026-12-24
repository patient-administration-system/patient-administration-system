// FR-248, SEC-9: an administrator pauses every outgoing message to patients from the reminders page, with a
// reason, sees who paused them and when, and resumes them. Against the mock API, which keeps the pause as the
// real one does; the server's own behaviour is tested in `tests/fr248_messaging_pause_test.rs`.
import { expect, test } from "./support/test";
import { keycloakLogin } from "./support/login";

test.describe.configure({ mode: "serial" });

test("an administrator pauses and resumes every outgoing message", async ({ page }) => {
  await keycloakLogin(page, "admin");
  await page.goto("/en-001/admin/reminders");
  const section = page.locator("section.messaging-pause");
  await expect(section.getByRole("heading", { name: "Outgoing messages" })).toBeVisible();
  await expect(section.getByText("Messages to patients are going out as normal.")).toBeVisible();

  // Text typed before the page's scripts have started can be lost, and then the browser refuses the empty field itself.
  await page.waitForLoadState("networkidle");

  // No reason, no pause: the browser stops it first, and the server too when the field is only spaces.
  const reason = section.getByLabel("Why are you pausing them? This is kept in the audit log.");
  await reason.fill("   ");
  await section.getByRole("button", { name: "Pause all messages" }).click();
  await expect(section.getByRole("alert")).toHaveText("Give a reason, up to 500 characters.");

  await reason.fill("Reminders went out with the wrong clinic address");
  await section.getByRole("button", { name: "Pause all messages" }).click();
  await expect(section.getByText(/Messages to patients are paused/)).toBeVisible();
  await expect(section.getByText("Reason: Reminders went out with the wrong clinic address")).toBeVisible();
  // Who paused them is the person, not the service that carried the request.
  const since = section.getByText(/^Paused since .+ by .+\.$/);
  await expect(since).toBeVisible();
  await expect(since).not.toContainText("svc:");

  // A reload still shows it: the pause lives in the API, not in the page.
  await page.reload();
  await expect(section.getByText(/Messages to patients are paused/)).toBeVisible();

  await section.getByRole("button", { name: "Resume messages" }).click();
  await expect(section.getByText("Messages to patients are going out as normal.")).toBeVisible();
});

test("the page refuses anyone who is not an administrator", async ({ page }) => {
  await keycloakLogin(page, "patient");
  const res = await page.goto("/en-001/admin/reminders");
  expect(res?.status()).toBe(403);
});
