// DTAC-12, NFR-6: the two machine-checkable parts of a manual accessibility pass, on the signed-in pages:
// 320 CSS pixels wide (what 400% zoom of a 1280-pixel window gives, WCAG 1.4.10 Reflow) and WCAG 1.4.12 text
// spacing. `accessibility-walkthrough.spec.ts` does the same for the pages a patient reaches from a message.
// A screen-reader pass and testing with disabled people still need people.
import { expect, test, type Page } from "@playwright/test";
import { INSPECTOR_ROUTES, PATIENT_ROUTES, STAFF_AND_ADMIN_ROUTES } from "./support/a11y-routes";
import { keycloakLogin } from "./support/login";

/** How far the page itself scrolls sideways. A table or a calendar may scroll inside its own box (1.4.10 exempts
 * content that needs two dimensions); the page around it may not. */
async function sideways(page: Page): Promise<number> {
  return page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
}

/** The elements that stick out of the page to the right or left, for the failure message. */
async function culprits(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const width = document.documentElement.clientWidth;
    const inScroller = (el: Element): boolean => {
      for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) {
        const s = getComputedStyle(p);
        if (/(auto|scroll|hidden|clip)/.test(s.overflowX)) return true;
      }
      return false;
    };
    const out: string[] = [];
    for (const el of Array.from(document.querySelectorAll<HTMLElement>("body *"))) {
      const r = el.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) continue;
      if ((r.right > width + 1 || r.left < -1) && !inScroller(el)) {
        const name = el.tagName.toLowerCase() + (el.className ? "." + String(el.className).split(" ")[0] : "");
        out.push(`${name} (${Math.round(r.left)} to ${Math.round(r.right)}) "${(el.innerText || "").slice(0, 24)}"`);
        if (out.length >= 4) break;
      }
    }
    return out;
  });
}

async function reflow(page: Page, routes: string[]): Promise<string[]> {
  const problems: string[] = [];
  for (const path of routes) {
    await page.goto(`/en-001${path}`);
    await page.waitForLoadState("networkidle");
    const over = await sideways(page);
    if (over > 1) problems.push(`${path} scrolls sideways by ${over}px: ${(await culprits(page)).join("; ")}`);
  }
  return problems;
}

async function spacing(page: Page, routes: string[]): Promise<string[]> {
  const problems: string[] = [];
  for (const path of routes) {
    await page.goto(`/en-001${path}`);
    await page.waitForLoadState("networkidle");
    const before = await sideways(page);
    // The page's CSP forbids an inline <style>, so apply the spacing as a constructed stylesheet.
    await page.evaluate(() => {
      const sheet = new CSSStyleSheet();
      sheet.replaceSync(`* { line-height: 1.5 !important; letter-spacing: 0.12em !important; word-spacing: 0.16em !important; }
                p { margin-bottom: 2em !important; }`);
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    });
    const found = await page.evaluate(() => {
      const bad: string[] = [];
      for (const el of Array.from(
        document.querySelectorAll<HTMLElement>("button, a, p, h1, h2, h3, label, legend, th"),
      )) {
        const s = getComputedStyle(el);
        // Text cut off where it cannot be scrolled back into view: hidden or clipped, not a scroller.
        const cuts = /(hidden|clip)/.test(s.overflowX) || /(hidden|clip)/.test(s.overflowY);
        const clipped = cuts && (el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1);
        if (clipped && (el.innerText || "").trim())
          bad.push(`${el.tagName} "${el.innerText.trim().slice(0, 30)}" is clipped`);
      }
      return bad.slice(0, 5);
    });
    const after = await sideways(page);
    if (after > Math.max(before, 1)) found.push(`the page scrolls sideways by ${after}px with the spacing applied`);
    for (const f of found) problems.push(`${path}: ${f}`);
  }
  return problems;
}

for (const [who, routes] of [
  ["patient", PATIENT_ROUTES],
  ["admin", STAFF_AND_ADMIN_ROUTES],
  ["inspector", INSPECTOR_ROUTES],
] as const) {
  test.describe(`signed in as ${who}`, () => {
    test.describe.configure({ timeout: 90_000 });

    test("at 320 pixels wide no page scrolls sideways", async ({ page }) => {
      await keycloakLogin(page, who);
      await page.setViewportSize({ width: 320, height: 640 });
      expect(await reflow(page, [...routes])).toEqual([]);
    });

    test("with WCAG 1.4.12 text spacing applied, no text is clipped", async ({ page }) => {
      await keycloakLogin(page, who);
      expect(await spacing(page, [...routes])).toEqual([]);
    });
  });
}
