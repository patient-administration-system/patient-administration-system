// FR-245 against the real PAS API (QUAL-20): the anonymous-figures page reads the real analytics feed, both
// reports, and shows either groups or the no-figures line, never an error page. (This API runs in trusted-caller
// mode, so the role header's limit is tested in the Rust suite, `user_auth_test.rs`.)
import { expect, test } from "@playwright/test";
import { keycloakLogin } from "../e2e/support/login";

test("the inspector reads both reports from the real analytics feed", async ({ page }) => {
  await keycloakLogin(page, "inspector");
  for (const path of ["/en-001/inspector", "/en-001/inspector?report=refills&by=notice_band&by=specialty"]) {
    const res = await page.goto(path);
    expect(res?.status(), path).toBe(200);
    await expect(page.getByRole("heading", { name: "Anonymous figures", level: 1 })).toBeVisible();
    await expect(page.getByTestId("summary")).toBeVisible();
    await expect(page.locator("table").or(page.getByText("There are no figures for this period."))).toBeVisible();
  }
});
