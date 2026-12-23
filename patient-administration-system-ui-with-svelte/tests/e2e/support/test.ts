// The `test` every browser spec uses. With E2E_COVERAGE=1 it also keeps which of the pages' own code Chromium ran, for
// `scripts/e2e-coverage.mjs` (FND-69); otherwise it is Playwright's.
import { test as base } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { randomUUID } from "node:crypto";

export * from "@playwright/test";

const DIR = "test-results/coverage/client";

export const test = base.extend({
  page: async ({ page }, use) => {
    if (process.env.E2E_COVERAGE !== "1") {
      await use(page);
      return;
    }
    await page.coverage.startJSCoverage({ resetOnNavigation: false });
    await use(page);
    // A test may have closed its page; what that page ran is then not known.
    if (page.isClosed()) return;
    const ran = await page.coverage.stopJSCoverage();
    mkdirSync(DIR, { recursive: true });
    const result = ran
      .filter((s) => s.url.includes("/_app/"))
      .map(({ url, functions }) => ({ url: new URL(url).pathname, functions }));
    writeFileSync(`${DIR}/${randomUUID()}.json`, JSON.stringify({ result }));
  },
});
