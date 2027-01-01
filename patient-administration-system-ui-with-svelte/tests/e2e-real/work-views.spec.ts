// Shared views of the work queue against the real PAS API (FND-185): the API lists a view shared with a role to a
// person who has it, going by the roles the UI's server names for them. The mock cannot prove that.
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { expect, test } from "@playwright/test";
import { keycloakLogin } from "../e2e/support/login";
import { DATABASE_URL } from "../../playwright.real-api.config";

const tag = randomUUID().slice(0, 8);

function share(name: string, role: string): void {
  execFileSync("psql", [
    DATABASE_URL,
    "-v",
    "ON_ERROR_STOP=1",
    "-qtA",
    "-c",
    `INSERT INTO work_views (id, name, created_by, queue, overdue, shared_with_role, created_at, updated_at)
     VALUES (gen_random_uuid(), '${name}', 'Team lead', 'booking', false, '${role}', now(), now())`,
  ]);
}

test("a view shared with one of the person's roles is listed and opens; another role's is not", async ({ page }) => {
  share(`Shared ${tag}`, "staff");
  share(`Hidden ${tag}`, "ward-4");
  await keycloakLogin(page, "admin");
  await page.goto("/en-001/work");
  const views = page.getByTestId("saved-views");
  await expect(views.getByRole("link", { name: `Shared ${tag}` })).toBeVisible();
  await expect(views).not.toContainText(`Hidden ${tag}`);
  await views.getByRole("link", { name: `Shared ${tag}` }).click();
  // Until then the page is the one before, with two marks of its own.
  await page.waitForURL(/[?&]saved=/);
  await expect(page.locator('main [aria-current="page"]')).toHaveText(`Shared ${tag}`);
  await expect(page.getByRole("heading", { name: "Work queue", level: 1 })).toBeVisible();
});
