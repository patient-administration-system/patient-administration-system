// FR-248 against the real PAS API (QUAL-20): an administrator pauses every outgoing message from the reminders
// page, the API records the pause and who asked, and the page resumes them. The mock suite has the same steps
// (`messaging-pause.spec.ts`); this one proves the UI's server may make these administrator-only calls on the
// person's behalf, and that the API's `svc:… for …` record is shown as the person.
import { expect, test } from "@playwright/test";
import { keycloakLogin } from "../e2e/support/login";

test("an administrator pauses and resumes outgoing messages through the real API", async ({ page }) => {
  await keycloakLogin(page, "admin");
  await page.goto("/en-001/admin/reminders");
  const section = page.locator("section.messaging-pause");
  const resume = section.getByRole("button", { name: "Resume messages" });
  // A run that stopped half-way may have left messages paused: start from running.
  if (await resume.isVisible()) await resume.click();
  await expect(section.getByText("Messages to patients are going out as normal.")).toBeVisible();

  const reason = `real-API check ${Date.now()}`;
  try {
    await section.getByLabel("Why are you pausing them? This is kept in the audit log.").fill(reason);
    await section.getByRole("button", { name: "Pause all messages" }).click();
    await expect(section.getByText(/Messages to patients are paused/)).toBeVisible();
    await expect(section.getByText(`Reason: ${reason}`)).toBeVisible();
    const since = section.getByText(/^Paused since .+ by .+\.$/);
    await expect(since).toBeVisible();
    await expect(since).not.toContainText("svc:");
    await page.reload();
    await expect(section.getByText(`Reason: ${reason}`)).toBeVisible();
  } finally {
    if (await resume.isVisible()) await resume.click();
  }
  await expect(section.getByText("Messages to patients are going out as normal.")).toBeVisible();
});
