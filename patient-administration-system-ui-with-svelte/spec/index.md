# UI specification

The SvelteKit UI for the Patient Administration System. The cross-subproject contract is in [`../../spec/index.md`](../../spec/index.md); this file records the decisions specific to the UI. When they disagree about the integration contract, the root spec wins.

## Roles and routes

| Route | Role | Data |
|---|---|---|
| `/signin`, `/signout`, `/privacy`, `/r/[token]`, `/o/[token]` | anyone | Sign-in/out, browser storage notice, single-use reply/offer links |
| `/my/appointments`, `/my/messages` | `patient` | Only the record named by the verified `person_id` claim |
| `/home`, `/appointments`, `/waitlist`, `/schedule`, `/patients`, `/enquiry`, `/wards`, `/suspicions`, `/work`, `/tolerances`, `/waits`, `/history` | `staff` or `admin` | PAS API (staff home, calendar, waitlist, schedule, search, enquiry, wards, suspicions, work queue, tolerances, waits, history) |
| `/inspector` | `aggregates-only` | Privacy-safe analytics feed only (FR-245) |
| `/admin/reminders` | `admin` | Letter templates and messaging pause (FR-248) |

Every route, form action and endpoint checks its role on the server (`src/lib/server/guard.ts`). The navigation only hides links (`src/lib/access.ts`). Every HTML response also carries a `<script type="application/ld+json">` Schema.org `SoftwareApplication` record matching its locale (`FR-261`).

## Components

Lily design system, exact-pinned: `svelte-calendar` (staff calendar, patient agenda), `svelte-data-grid` (patient search), `svelte-gantt-chart` (four-week schedule), `svelte-headless`, `svelte-kanban-board` (waitlist), `svelte-record-editor` (a message template on `/admin/reminders`, in a side panel), and `svelte-theme-picker` (Follow this device, Light, Dark; NFR-30). Their labels come from the catalogue where the widget allows.

- Kanban 0.8.1 names each card cell by its full visible text (title, subtitle, badges), so cards keep their structure. (0.8.0 named it by the title alone, which fails WCAG 2.5.3; the earlier workaround of folding everything into the title is gone.) `tests/e2e/waitlist.spec.ts` pins this.
- The calendar's view buttons are given a minimum size (WCAG 2.5.8).
- The record editor holds a local draft and sends nothing itself. `TemplateEditor.svelte` posts the page's `save` action with the version the template had when the editor opened, so a change made meanwhile is refused (FR-6). Editing a template needs JavaScript; the Edit button is disabled until the script runs. The template as it stands is in the page without it.

## Security

Backend-for-frontend. OIDC code flow with PKCE; ID token verified (RS256, issuer, audience, expiry, nonce); sessions server-side; cookie `__Host-pas_oidc`, httpOnly, Secure, SameSite=Lax; 8 hours maximum, 30 minutes idle. The API bearer token never reaches the browser. A strict CSP (`vite.config.ts`) and the header set in `src/lib/security-headers.ts`.

## Tests

Vitest (`tests/unit`, pure unit tests opt into `// @vitest-environment node` per `TO-UI-1`), Playwright with axe and a real Keycloak (`tests/e2e`, one worker), a 390x844 project (`mobile.spec.ts`). See [`../../spec/11-testing-strategy.md`](../../spec/11-testing-strategy.md) and [`../../spec/locales.md`](../../spec/locales.md).

## Not done

Manual accessibility audit; fluent translation review (`governance/translation-review.md`); Lily widget label translation; `sitemap.xml` with `hreflang`.
