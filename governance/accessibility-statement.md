# Accessibility statement (DRAFT, NOT PUBLISHED)

This is a draft of the statement DTAC D1.4.3 asks for. **It must not be published until the checks it describes have been done by people.** What is true today:

## Compliance status

We have not claimed conformance to WCAG 2.2 level AA. The UI is **not yet fully tested**.

## What has been checked, by machine

- axe-core, with the WCAG 2.0, 2.1 and 2.2 A and AA rule tags, finds no serious or critical issue on every page route, signed in as a patient and as an administrator, and on the sign-in page in English, Welsh, Arabic and Chinese (`patient-administration-system-ui-with-svelte/tests/e2e/a11y.spec.ts`).
- No page scrolls sideways at 390 pixels wide (`mobile.spec.ts`), and the pages a patient reaches from a message (the reply link, the offer link, sign-in) do not at 320 pixels either, which is what 400% zoom of a 1280-pixel window gives (WCAG 1.4.10, `accessibility-walkthrough.spec.ts`).
- With the WCAG 1.4.12 text-spacing overrides applied (line height 1.5, letter spacing 0.12em, word spacing 0.16em, paragraph spacing 2em), nothing on those pages is clipped or scrolls sideways (same file).
- The reply link and the offer link can be used from the keyboard alone: the skip link is the first stop, focus is always visible, a button works with Enter or Space, the reasons for cancelling work with the arrow keys and Tab leaves them, and nothing traps focus (same file). The same pages also work with scripts turned off (`reply-link.spec.ts`).
- Signed in as a patient, as staff and as the anonymous-figures role, no page scrolls sideways at 320 pixels wide, and with the WCAG 1.4.12 text-spacing overrides no text is cut off (`signed-in-reflow.spec.ts`, added 2026-12-10; it found nothing to fix). A table, calendar or chart may scroll inside its own box, which WCAG 1.4.10 allows for content that needs two dimensions; nobody has yet judged whether each such box is usable at that size.
- Signed in as a patient, as staff and as the anonymous-figures role, every page can be walked with the Tab key alone (`signed-in-keyboard.spec.ts`, added 2026-12-11; it found nothing to fix): the first stop is the skip link and the stop after it is in the main content; every link, button and field on the page is reached; each shows where the focus is; and the focus leaves the page at the end. The language menu and the theme menu in the header are opened, used and closed by keyboard in the same file; that found one fault, fixed the same day: Escape did not close the language menu, so a keyboard user who opened it had to pass every language to get out. It does not judge whether the order makes sense, and does not operate the calendar or the board with the arrow keys.
- The page declares its language and direction (`lang`, `dir`); Arabic is right to left.
- A skip link, labelled form fields and visible focus.

Automated checks find only part of the problems. They do not replace the manual work below.

## Not yet done

- Doing each staff task from the keyboard from start to finish (booking, moving a card on the board, the calendar's arrow keys): the Tab walk above shows that every control can be reached and shows the focus, not that each task can be completed. The arrow keys inside the appointments calendar (by day, by week, Home and End, Page Down, right to left in Arabic) and the waitlist board (between cards, columns and headings) are tested in `arrow-keys.spec.ts` (2026-12-11); the board is read-only, so moving a card is not tested.
- Screen-reader testing (NVDA, JAWS, VoiceOver, TalkBack).
- At 400% zoom on the signed-in pages: whether the tables, calendar and charts that scroll inside their own box can really be used (the machine check above only shows the page around them does not scroll).
- Review of the Lily calendar, board, chart and grid widgets by assistive-technology users.
- Testing with disabled patients and staff.

## Known issues

- Dates and times are shown on the clinic's clock (`PAS_TIMEZONE`) in a fixed day-month-year, 24-hour form, not in the reader's own regional form.
- Widget-internal text that Lily does not let us translate may remain in English in some languages.

## Contact and enforcement

To be completed by the deploying organisation: a way to report a problem, a response time, and the route to the enforcement body.

## A fault the keyboard checks found (2026-10-19)

The reply and offer pages sent `Referrer-Policy: no-referrer`. With that policy a browser sends `Origin: null` on a plain form post, which SvelteKit refuses as cross-site (403). A patient who tapped a button before the page had finished loading, or with scripts off, got an error instead of their answer. The policy is now `same-origin` (the link's token still never goes to another site), and a test submits the form with scripts off.
