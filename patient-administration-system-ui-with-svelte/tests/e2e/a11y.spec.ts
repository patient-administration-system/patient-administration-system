// NFR-6: WCAG 2.2 AA, checked automatically with axe on every route.
// This is only the automated part. Automated checks find roughly a third of accessibility
// problems; a keyboard and screen-reader pass, and a published statement, are still owed (DTAC-12).
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import {
  AXE_TAGS,
  INSPECTOR_ROUTES,
  PATIENT_ROUTES,
  ROUTE_PATTERNS,
  STAFF_AND_ADMIN_ROUTES,
} from "./support/a11y-routes";
import { keycloakLogin } from "./support/login";

/** Page routes, from the route tree: `src/routes/my/messages/+page.svelte` is `/my/messages`. */
function routes(dir = join(process.cwd(), "src/routes"), prefix = ""): string[] {
  return readdirSync(dir).flatMap((name) => {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) return routes(p, `${prefix}/${name}`);
    return name === "+page.svelte" ? [prefix || "/"] : [];
  });
}

// Every route is audited somewhere below. Add a new route to one of these lists, or the coverage
// test fails. `/` only redirects, so it is audited through where it lands.
// How a page is judged ready to scan. `networkidle` waits for 500 ms with no request, on every page. `content` waits
// for the page's heading and its fonts: on the staff and administrator pages (TST-3, 2026-12-12) it gave the same
// violations at every impact level, the same page content when scanned (element count and text length), and took
// about 4.2 s a theme instead of 10.6 s, over three runs each at desktop and 390 px width. The patient and anonymous-figures
// sweeps (TST-7) took about 1.1 s instead of 2.2 s each, and the public pages (sign-in, privacy, reply and offer links in
// their locales) about 18 s instead of 32 to 42 s in all, each with the same violations and content. So every page here
// waits for its content; `networkidle` stays for a page that may need it.
type Ready = "networkidle" | "content";

async function audit(page: Page, path: string, locale = "en-001", ready: Ready = "content") {
  await page.goto(`/${locale}${path}`);
  if (ready === "content") {
    await expect(page.locator("h1").first()).toBeVisible();
    await page.evaluate(() => document.fonts.ready);
  } else {
    await page.waitForLoadState("networkidle");
  }
  const results = await new AxeBuilder({ page }).withTags(AXE_TAGS).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(
    bad.map(
      (v) =>
        `${v.id} (${v.impact}): ${v.nodes
          .slice(0, 2)
          .map((n) => n.target.join(" "))
          .join(", ")}`,
    ),
    `${locale}${path}`,
  ).toEqual([]);
}

test("every route is audited (a new route fails this until it is added above)", () => {
  const known = new Set(["/", ...ROUTE_PATTERNS].map((r) => r.split("?")[0]));
  expect(routes().filter((r) => !known.has(r))).toEqual([]);
});

// NFR-30: every route in the light and the dark theme. `light` and `dark` are the browser's setting
// with no choice made, so this also checks the server leaves `prefers-color-scheme` in charge.
for (const scheme of ["light", "dark"] as const) {
  test.describe(scheme, () => {
    test.use({ colorScheme: scheme });

    for (const locale of ["en-001", "cy-001", "ar-001", "zh-cn"]) {
      test(`sign-in page, ${locale}`, async ({ page }) => {
        await audit(page, "/signin", locale);
      });
    }

    for (const locale of ["en-001", "cy-001", "ar-001", "zh-cn"]) {
      test(`privacy page, ${locale}`, async ({ page }) => {
        await audit(page, "/privacy", locale);
      });
    }

    // The theme picker's listbox, open, as a keyboard user sees it.
    test("the theme menu, open", async ({ page }) => {
      await page.goto("/en-001/signin");
      await page.getByRole("button", { name: "Theme" }).click();
      await expect(page.getByRole("listbox", { name: "Theme" })).toBeVisible();
      const results = await new AxeBuilder({ page }).withTags(AXE_TAGS).analyze();
      expect(
        results.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id),
      ).toEqual([]);
    });

    const LINK_TOKEN = "a".repeat(64);
    for (const locale of ["en-001", "cy-001", "ar-001"]) {
      test(`reply-link page, ${locale}`, async ({ page }) => {
        await audit(page, `/r/${LINK_TOKEN}`, locale);
      });
    }

    for (const locale of ["en-001", "cy-001", "ar-001"]) {
      test(`offer-link page, ${locale}`, async ({ page }) => {
        await audit(page, `/o/${"a".repeat(64)}`, locale);
      });
    }

    test("reply-link page, the are-you-sure step", async ({ page }) => {
      await page.goto(`/en-001/r/${"b".repeat(64)}`);
      await page.getByRole("button", { name: "Cancel my appointment" }).click();
      await expect(page.getByRole("heading", { name: "Are you sure?" })).toBeVisible();
      const results = await new AxeBuilder({ page }).withTags(AXE_TAGS).analyze();
      expect(
        results.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id),
      ).toEqual([]);
    });

    for (const locale of ["en-001", "cy-001", "ar-001"]) {
      test(`reply-link page, the choose-a-new-time step, ${locale}`, async ({ page }) => {
        await page.goto(`/${locale}/r/${"a".repeat(64)}`);
        await page.locator('form[action="?/reschedule"] button').click();
        await expect(page.locator('form[action="?/rebook"] button').first()).toBeVisible();
        const results = await new AxeBuilder({ page }).withTags(AXE_TAGS).analyze();
        expect(
          results.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id),
        ).toEqual([]);
      });
    }

    test("patient pages", async ({ page }) => {
      await keycloakLogin(page, "patient");
      for (const r of PATIENT_ROUTES) await audit(page, r);
    });

    test("staff and administrator pages", async ({ page }) => {
      await keycloakLogin(page, "admin");
      for (const r of STAFF_AND_ADMIN_ROUTES) await audit(page, r);
    });

    test("the anonymous-figures page", async ({ page }) => {
      await keycloakLogin(page, "inspector");
      for (const r of INSPECTOR_ROUTES) await audit(page, r);
    });
  });
}
