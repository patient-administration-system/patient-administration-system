# Changelog

## [Unreleased]

- A sign-in in progress is kept by the browser that started it, in a `__Host-` cookie, not on the server. One visitor could use up the sign-ins of a whole deployment (NFR-55, FND-166). Sign-ins under way during the upgrade must be started again.
- Reading the identity provider's metadata and keys ends after eight seconds (FND-163), and the log holds only provider error codes that are known (FND-230).

- **Breaking:** the server does not start when `OIDC_SESSION_HOURS` or `OIDC_IDLE_MINUTES` is not a length of time. It used the default without a word (NFR-20, FND-239).
- The work queue marks the saved view that is shown, keeps it after an action, and shows the views shared with the person's roles (FR-302, FND-184, FND-185).
- A fault while reading the provider's keys no longer throws away a refresh token just received, which signed the person out (FND-183).
- An answer from the API without what a page reads gives the error page. The work queue, ward, enquiry and suspected-conditions pages failed with a `500`, and the reminders page could say that messages were going out when the API had not said so (FR-156, FND-244).
- The history page names the person who made a change, not the service that passed it on (FND-186).

- The generated API types include the CSV request body for the equity lookup (FR-145).

- Refresh the generated FHIR types for the Patient list limit and Patient and Practitioner responses (FR-285). The UI continues to use the REST routes.

- Render uncalibrated reason labels, retain partial calendar support results and warn when data is incomplete. The container probe requires the sign-in page.

### Fixed
- The staff schedule now uses the first instant of each clinic day when the local clock skips or repeats midnight (FR-10, QUAL-40).
- The "Goes by" heading in Italian, Japanese, Russian and `hi-np` (FR-283). Still first drafts.

### Added
- The patient search shows the name a person goes by, such as a middle name, in a column of its own when someone listed has one (FR-283). The heading is a first draft in every language but English.

### Changed
- Vitest measures the whole UI against a 99% line floor. The server library keeps its four 95% floors. Tests now cover the rendered pages, form actions, sign-in and Redis recovery (FND-141).
- Svelte's deprecated `use:` actions and `{@const}` tags are attachments and declaration tags (DEP-12). `pnpm run check` fails on a warning.

### Added
- Schema.org `SoftwareApplication` JSON-LD in `<head>` of every HTML page matching the page locale and all eight SPDX licence URLs (`FR-261`, `src/lib/server/schema-org.ts`).

### Changed
- DevDependencies updated (Dependabot #56 / DEP-10): `@sveltejs/kit` 3.5.3, `eslint` 10.17.0, `jsdom` 31.3.0, `prettier` 3.10.3, `svelte` 5.61.1, `svelte-check` 4.8.1, `typescript-eslint` 8.76.0, `vite` 8.4.4.

### Added
- The reminders page shows each message template as text, with an Edit button that opens it in Lily's record editor (`@lilydesignsystem/svelte-record-editor` 0.3.0) in a side panel (FR-6, UI-8). Cancel, Close and Escape drop the edit; a save the server refuses keeps what was typed. Channels nobody changed keep their stored order, which is the order they are tried in: saving used to put them in the menu's order. Editing now needs JavaScript. The four new strings are first drafts in every locale but English.
- The reminders page (`/admin/reminders`) shows whether outgoing messages to patients are paused (FR-248), since when, by whom and why, with buttons to pause (a reason is required) and to resume. The 11 strings are first drafts in every locale but English.
- `/privacy`, linked from every page's footer: what the pages keep in the browser (the theme, the language, the sign-in session and its sign-in check), where, for how long and why. The 13 strings are first drafts in every locale but English.
- A dark theme for staff and patients (NFR-30, UI-4). With no choice made, the page follows the browser's light or dark setting, from the first paint and when it changes. A theme menu on every page offers Follow this device, Light and Dark; the choice is kept in a `theme` cookie for a year, outlives signing out, and works with no script. Every route passes the axe audit in both. The four strings are first drafts in every locale but English.

### Fixed
- The container ends by itself when it is asked to stop (NFR-51), after the requests under way. It did nothing at `SIGTERM`, so each stop waited for the container runtime to kill it, and cut off whatever it was doing.
- The enquiry, history and anonymous-figures pages show statuses, actions, reasons and groups in words, not as the PAS's codes (FR-276, FND-56). The 86 strings are first drafts in every language but English.
- A reply link or an offer link opens with an expired session cookie (FND-52). An "Older" link in the patient's pages whose cursor is refused starts the list again (FND-53). A message in the portal carries its own language and keeps its line breaks (FND-55).
- The schedule and the calendar say in words that a visit was cancelled, missed or completed (FND-36), and a patient search that stops short says so (FND-38).
- The home page's rides and the patient's messages show the clinic's time, not the server's (FND-39). The lint refuses a date formatted without a zone.
- A fault at the identity provider no longer signs people out (NFR-50, FND-40). Only a refusal ends a session. A session is refreshed once at a time, across replicas, and using a page no longer writes its tokens back.
- A role taken away at the identity provider is gone at the next refresh, not at the next sign-in (NFR-50, FND-41).
- Escape closes the language menu and returns the focus to its heading. A keyboard user who opened it used to have to pass every language to get out. Found by the new keyboard tests of the header menus (`signed-in-keyboard.spec.ts`).
- A page loads only its own language: English, the fallback, is in the bundle, and the page's language is loaded before it renders (on the server by the request hook, in the browser by the root layout's load). All ten catalogues used to ship in one chunk, about 70 KB gzipped, and the privacy page's text pushed it past the 50 KB budget, failing CI's UI job since f344feb.
- Signing out with `OIDC_END_SESSION=true` left the person on the page looking signed in, though the session had ended: the CSP's `form-action 'self'` blocked the redirect to the identity provider, and the provider refused the localised return address. The provider's origin is now allowed in `form-action`, and the return address is the bare `/signin`, which a deployment registers once.

### Changed
- Lily packages: `svelte-calendar` 0.7.4, `svelte-data-grid` 0.12.0, `svelte-gantt-chart` 0.8.4, `svelte-headless` 0.23.0, `svelte-kanban-board` 0.8.5, `svelte-theme-picker` 0.6.1 (DEP-8). Their element ids are now the same on the server and in the browser.
- The theme menu is the Lily theme picker (`@lilydesignsystem/svelte-theme-picker` 0.4.0): Follow this device, Light and Dark, kept in the `theme` cookie and in localStorage once a person chooses, and read by the server for the first paint. The `POST /theme` form is gone, so choosing a theme needs JavaScript; following the device does not.
- `@lilydesignsystem/svelte-headless` 0.8.0 to 0.9.0. It adds record lists and healthcare display components, none used yet; nothing used here changed. The other Lily packages were already at their latest.
- The staff and patient themes no longer copy the NHS England design system (QUAL-40). They keep their layout, density and contrast, with a palette that belongs to no service: a teal primary in place of NHS Blue, and the primary colour as the focus ring in place of the yellow. Their names are `pas-staff` and `pas-patient`. A deployment that wants a national or organisational look replaces `static/assets/themes/staff.css` and `patient.css` with that Lily theme.

### Added
- A home page for staff (WPAS-5, FR-219), where staff now land: a tile for each area their role may use, and how many suspected conditions are past their target.
- `/suspicions`: open suspected conditions, longest wait first, filtered by condition, with the subtype (a tumour site, a type of diabetes or dementia) and the target (WPAS-1). The conditions come from the API's active profile (WPAS-8); a code the catalogues do not name is shown by the profile's own name.
- `/enquiry?patient=`: everything the PAS holds for one patient (WPAS-3). The PAS records the read.
- `/wards?ward=`: each bed of a ward and who is in it (WPAS-4).
- The 68 new strings are first drafts in every locale but English.
- `/wards` with no ward chosen lists each facility's active wards to choose from. Its two strings are first drafts in every locale but English.
- Each name in the patient search links to that patient's enquiry.

### Changed
- The request bodies the server side sends to the PAS API are typed from the API contract, so a misspelt or missing field fails `pnpm run check`. A cancelling patient's reason must be one of the PAS's barrier codes (QUAL-15).
- Every server-side call to the PAS API carries the page request's `X-Request-Id`, so a failing page can be followed into the API's logs, and every response says it. An incoming id is kept when it is a safe shape (letters, digits, `.`, `_` and `-`, at most 128) and replaced with a new one otherwise.
- A cut list on `/waits`, on `/tolerances` (the open alerts) and in a patient's contact log on `/history` links to its next page, and a later page links back to the first. The page passes the PAS's signed cursor through its own `?cursor=`; one that is not the shape the PAS writes is never sent, and one the PAS refuses (from before a restart, say) goes back to the first page. The two link texts are first drafts in every locale but English.
- `/tolerances`, `/waits` and a patient's contact log on `/history` say when the list is not complete, and how many it shows (QUAL-49). The text is a first draft in every locale but English.
- `@playwright/test` 1.65.0 to 1.65.1 (the browser suite only; no test changed).
- `@lilydesignsystem/svelte-kanban-board` 0.8.0 to 0.8.1. A card cell is now named from its content (title, subtitle, badges) instead of an `aria-label` made from the title alone, which fixes WCAG 2.5.3. The waitlist cards keep their subtitle and priority badge again; the workaround that folded everything into the title is removed. `tests/e2e/waitlist.spec.ts` fails on 0.8.0.
- The browser suite's mock API port is configurable (`MOCK_PORT`), because another project on the same machine can hold 4181; one retry in CI.

### Added
- Project created: SvelteKit 3, Svelte 5, TypeScript 6, Vite 8, adapter-node, pnpm, Node 26, Vitest, Playwright.
- Keycloak OpenID Connect sign-in (authorization code with PKCE), server-side sessions, httpOnly `__Host-` cookie.
- Patient pages: `/my/appointments`, `/my/messages` (secure portal inbox).
- Staff pages: `/appointments` (calendar), `/waitlist` (kanban), `/schedule` (gantt), `/patients` (data grid).
- Administrator page `/admin/reminders` to edit message templates and their channels.
- Lily components: `svelte-calendar`, `svelte-kanban-board`, `svelte-gantt-chart`, `svelte-data-grid`.
- `Containerfile`.
