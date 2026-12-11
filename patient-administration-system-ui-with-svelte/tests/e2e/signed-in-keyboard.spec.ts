// DTAC-12, NFR-6: what a machine can check of keyboard use on the signed-in pages (WCAG 2.1.1 Keyboard, 2.1.2
// No Keyboard Trap, 2.4.1 Bypass Blocks, 2.4.7 Focus Visible). On every route, with the Tab key alone: the
// first stop is the skip link and it moves focus into the main content; every link, button and field on the
// page is reached; each one shows where the focus is; and the focus leaves the page again at the end.
// `accessibility-walkthrough.spec.ts` does the patient's reply and offer links by hand-written steps. Whether
// the order makes sense to a person, and a screen reader, still need people.
import { expect, test, type Page } from "@playwright/test";
import { INSPECTOR_ROUTES, PATIENT_ROUTES, STAFF_AND_ADMIN_ROUTES } from "./support/a11y-routes";
import { keycloakLogin } from "./support/login";

/** More Tab presses than any page has stops: reaching it means the focus never came back out. */
const MAX_STOPS = 600;

interface Stop {
  key: string;
  label: string;
  visible: boolean;
  indicated: boolean;
}

/** What has the focus now, or null when it is on the page itself (before the first stop, or after the last). */
async function focused(page: Page): Promise<Stop | null> {
  return page.evaluate(() => {
    const el = document.activeElement as HTMLElement | null;
    if (!el || el === document.body || el === document.documentElement) return null;
    const w = window as unknown as { __stops?: WeakMap<Element, number>; __n?: number };
    w.__stops ??= new WeakMap();
    if (!w.__stops.has(el)) w.__stops.set(el, (w.__n = (w.__n ?? 0) + 1));
    const r = el.getBoundingClientRect();
    const s = getComputedStyle(el);
    const outlined = s.outlineStyle !== "none" && parseFloat(s.outlineWidth) > 0;
    const shadowed = s.boxShadow !== "none";
    const name = (el.getAttribute("aria-label") || el.innerText || el.getAttribute("name") || el.id || "").trim();
    return {
      key: String(w.__stops.get(el)),
      label: `${el.tagName.toLowerCase()} "${name.slice(0, 30)}"`,
      visible: r.width > 0 && r.height > 0 && s.visibility !== "hidden",
      indicated: outlined || shadowed,
    };
  });
}

/** The links, buttons and fields a keyboard user should be able to reach: one per group of radio buttons. */
async function reachable(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const groups = new Set<string>();
    const out: string[] = [];
    const all = document.querySelectorAll<HTMLElement>(
      "a[href], button, input:not([type=hidden]), select, textarea, summary, [tabindex]",
    );
    for (const el of Array.from(all)) {
      if (el.tabIndex < 0) continue;
      if ((el as HTMLButtonElement).disabled) continue;
      if (el.closest("[inert], [hidden]")) continue;
      // Inside a closed <details> (the language menu) nothing is rendered and nothing takes the focus, rightly.
      const closed = el.closest("details:not([open])");
      if (closed && el.tagName !== "SUMMARY") continue;
      const r = el.getBoundingClientRect();
      const s = getComputedStyle(el);
      // The skip link sits off the page until it has the focus, so size is not the test for it.
      const skip = el.classList.contains("skip-link");
      if (!skip && (r.width === 0 || r.height === 0 || s.visibility === "hidden" || s.display === "none")) continue;
      if (el instanceof HTMLInputElement && el.type === "radio") {
        const group = `${el.form?.id ?? ""}/${el.name}`;
        if (groups.has(group)) continue;
        groups.add(group);
      }
      const name = (el.getAttribute("aria-label") || el.innerText || el.getAttribute("name") || el.id || "").trim();
      out.push(`${el.tagName.toLowerCase()} "${name.slice(0, 30)}"`);
    }
    return out;
  });
}

async function walk(page: Page, routes: readonly string[]): Promise<string[]> {
  const problems: string[] = [];
  for (const path of routes) {
    await page.goto(`/en-001${path}`);
    await page.waitForLoadState("networkidle");
    const expected = await reachable(page);

    // The first stop is the skip link, and it works.
    await page.keyboard.press("Tab");
    const first = await focused(page);
    if (!first || !/skip/i.test(first.label)) {
      problems.push(`${path}: the first Tab stop is ${first?.label ?? "nothing"}, not the skip link`);
      continue;
    }
    // A browser moves its starting point to the target without giving it the focus, so the proof is the next
    // stop: it must be in the main content (or after it, on a page whose main content has nothing to stop on),
    // never back in the header.
    await page.keyboard.press("Enter");
    await page.keyboard.press("Tab");
    const landed = await page.evaluate(() => {
      const el = document.activeElement;
      const main = document.querySelector("main");
      if (!main) return "there is no main element";
      if (!el || el === document.body) return "";
      if (main.contains(el)) return "";
      const after = !!(main.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING);
      return after && main.querySelector("a[href], button, input, select, textarea, summary") === null
        ? ""
        : `${el.tagName.toLowerCase()} "${(el.textContent || "").trim().slice(0, 30)}"`;
    });
    if (landed) problems.push(`${path}: after the skip link the next stop is ${landed}, not in the main content`);

    // From the top again: every stop is seen once, shows the focus, and the walk ends.
    await page.goto(`/en-001${path}`);
    await page.waitForLoadState("networkidle");
    const seen = new Map<string, Stop>();
    let ended = false;
    let start = "";
    for (let i = 0; i < MAX_STOPS; i++) {
      await page.keyboard.press("Tab");
      const stop = await focused(page);
      // Out of the page, or round to the first stop again: the walk is over.
      if (!stop || stop.key === start) {
        ended = true;
        break;
      }
      // Anywhere else it has been before: the focus did not move on, or went backwards. That is a trap.
      if (seen.has(stop.key)) {
        problems.push(`${path}: Tab does not move the focus on from ${stop.label} (a keyboard trap)`);
        ended = true;
        break;
      }
      if (!start) start = stop.key;
      seen.set(stop.key, stop);
    }
    if (!ended)
      problems.push(`${path}: the focus never left the page in ${MAX_STOPS} presses of Tab (a keyboard trap)`);
    const hidden = [...seen.values()].filter((s) => !s.visible).map((s) => s.label);
    if (hidden.length)
      problems.push(`${path}: the focus goes to something that cannot be seen: ${hidden.slice(0, 3).join(", ")}`);
    const unmarked = [...seen.values()].filter((s) => s.visible && !s.indicated).map((s) => s.label);
    if (unmarked.length)
      problems.push(
        `${path}: nothing shows the focus on ${unmarked.length} stop(s): ${unmarked.slice(0, 3).join(", ")}`,
      );
    if (ended && seen.size < expected.length) {
      const got = new Set([...seen.values()].map((s) => s.label));
      const missed = expected.filter((e) => !got.has(e));
      problems.push(
        `${path}: Tab reached ${seen.size} of ${expected.length} links, buttons and fields; not reached: ${missed.slice(0, 4).join(", ")}`,
      );
    }
  }
  return problems;
}

for (const [who, routes] of [
  ["patient", PATIENT_ROUTES],
  ["admin", STAFF_AND_ADMIN_ROUTES],
  ["inspector", INSPECTOR_ROUTES],
] as const) {
  test.describe(`signed in as ${who}`, () => {
    test.describe.configure({ timeout: 240_000 });

    test("every page can be used with the Tab key alone", async ({ page }) => {
      await keycloakLogin(page, who);
      expect(await walk(page, routes)).toEqual([]);
    });
  });
}

// The two menus in the header of every page, with the keyboard alone (WCAG 2.1.1, 4.1.2).
test.describe("the header menus, by keyboard", () => {
  test("the language menu opens with Enter, Escape closes it, and a language can be chosen", async ({ page }) => {
    await page.goto("/en-001/privacy");
    await page.waitForLoadState("networkidle");
    const menu = page.locator("details.languages");
    const heading = menu.locator("summary");
    await heading.focus();
    await page.keyboard.press("Enter");
    await expect(menu).toHaveJSProperty("open", true);
    await page.keyboard.press("Tab");
    await expect(menu.locator("a").first()).toBeFocused();
    // Escape closes it and the focus goes back to where it was opened from, not to the top of the page.
    await page.keyboard.press("Escape");
    await expect(menu).toHaveJSProperty("open", false);
    await expect(heading).toBeFocused();
    // Open again and choose the first language: the page comes back in it.
    await page.keyboard.press("Enter");
    await page.keyboard.press("Tab");
    const chosen = await menu.locator("a").first().getAttribute("hreflang");
    await page.keyboard.press("Enter");
    await expect(page.locator("html")).toHaveAttribute("lang", chosen!);
    expect(new URL(page.url()).pathname).toBe(`/${chosen}/privacy`);
  });

  test("the theme menu opens with Enter, the arrow keys move, Enter chooses and Escape closes", async ({
    page,
    context,
  }) => {
    await page.goto("/en-001/privacy");
    await page.waitForLoadState("networkidle");
    const button = page.locator(".themes button[aria-haspopup=listbox]");
    const list = page.locator(".themes [role=listbox]");
    const before = await page.locator("html").getAttribute("data-theme");
    expect(before).not.toBe("dark");
    await button.focus();
    await page.keyboard.press("Enter");
    await expect(button).toHaveAttribute("aria-expanded", "true");
    await expect(list).toBeVisible();
    // Escape closes without choosing, and the focus is back on the button.
    await page.keyboard.press("Escape");
    await expect(button).toHaveAttribute("aria-expanded", "false");
    await expect(button).toBeFocused();
    // Nothing was chosen, so nothing is kept (NFR-30: the cookie exists only once a person chooses).
    await expect(page.locator("html")).toHaveAttribute("data-theme", before!);
    expect((await context.cookies()).find((c) => c.name === "theme")).toBeUndefined();
    // Open, move down one (Dark) and choose it.
    await page.keyboard.press("Enter");
    await page.keyboard.press("ArrowDown");
    await expect(list).toHaveAttribute("aria-activedescendant", /option-1$/);
    await page.keyboard.press("Enter");
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    expect((await context.cookies()).find((c) => c.name === "theme")?.value).toBe("dark");
    await expect(button).toHaveAttribute("aria-expanded", "false");
    await expect(button).toBeFocused();
  });
});
