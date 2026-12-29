# Locales

Applies to the SvelteKit UI. Requirements NFR-4 and NFR-5 ([`07-non-functional-requirements.md`](07-non-functional-requirements.md)).

## Codes

`<language>-<region>`, lowercase, hyphenated. `-001` is the UN M.49 code for "world": a language with no regional variant. **No bare two-letter code appears anywhere**: not as a locale, a catalogue file name, a URL prefix or a label.

| Code | Language | Direction | Catalogue status |
|---|---|---|---|
| `en-001` | English (source of truth, default) | ltr | Source |
| `cy-001` | Welsh | ltr | AI draft, **unreviewed** |
| `de-001`, `de-de` | German | ltr | AI draft, unreviewed (identical text) |
| `ar-001` | Arabic | **rtl** | AI draft, unreviewed |
| `es-001` | Spanish | ltr | AI draft, unreviewed |
| `fr-001` | French | ltr | AI draft, unreviewed |
| `hi-001` | Hindi | ltr | AI draft, unreviewed |
| `zh-001`, `zh-cn` | Simplified Chinese | ltr | AI draft, unreviewed (identical text) |
| `ar-dz`, `ar-eg` | Arabic | **rtl** | AI draft, unreviewed (identical text to `ar-001`) |
| `bn-001`, `bn-bd`, `bn-in` | Bengali | ltr | AI draft, unreviewed (identical text) |
| `cy-ar`, `cy-gb` | Welsh | ltr | AI draft, unreviewed (identical text to `cy-001`) |
| `da-001` | Danish | ltr | AI draft, unreviewed |
| `de-at` | German | ltr | AI draft, unreviewed (identical text to `de-001`, `de-de`) |
| `en-gb` | English | ltr | AI draft, unreviewed (identical text to `en-001`) |
| `en-us` | English | ltr | AI draft, unreviewed |
| `es-es` | Spanish | ltr | AI draft, unreviewed |
| `es-mx` | Spanish | ltr | AI draft, unreviewed |
| `fr-ca` | French | ltr | AI draft, unreviewed |
| `fr-fr` | French | ltr | AI draft, unreviewed (identical text to `fr-001`) |
| `hi-in` | Hindi | ltr | AI draft, unreviewed (identical text to `hi-001`) |
| `hi-np` | Hindi | ltr | AI draft, unreviewed |
| `id-001`, `id-id`, `id-my` | Indonesian | ltr | AI draft, unreviewed (identical text) |
| `it-001`, `it-it` | Italian | ltr | AI draft, unreviewed (identical text) |
| `ja-001`, `ja-jp` | Japanese | ltr | AI draft, unreviewed (identical text) |
| `ko-001`, `ko-kr` | Korean | ltr | AI draft, unreviewed (identical text) |
| `nl-001`, `nl-nl` | Dutch | ltr | AI draft, unreviewed (identical text) |
| `pt-001`, `pt-br` | Portuguese | ltr | AI draft, unreviewed (identical text) |
| `pt-pt` | Portuguese | ltr | AI draft, unreviewed |
| `ru-001`, `ru-by`, `ru-ru` | Russian | ltr | AI draft, unreviewed (identical text) |
| `sv-001`, `sv-se` | Swedish | ltr | AI draft, unreviewed (identical text) |
| `sw-001`, `sw-tz` | Swahili | ltr | AI draft, unreviewed (identical text) |
| `ur-001` | Urdu | **rtl** | AI draft, unreviewed |
| `vi-001`, `vi-vn` | Vietnamese | ltr | AI draft, unreviewed (identical text) |
| `zh-tw` | Traditional Chinese | ltr | AI draft, unreviewed |

Review status is tracked in [`../governance/translation-review.md`](../governance/translation-review.md). Welsh must be reviewed by a first-language speaker before patients see it.

## URLs

Every page lives under its locale: `/cy-001/my/appointments`. The routes are not moved: the universal `reroute` hook strips a supported prefix before matching, so `/cy-001/signin` is served by `/signin`.

- A bare GET (`/signin`) is redirected (302) to the prefixed URL, choosing the locale from the `locale` cookie, then `Accept-Language` (the exact locale, else the language's first: `de-DE` gives `de-de`, `de-CH` gives `de-001`), then `en-001`.
- A two-letter prefix (`/en/signin`) is **not** a locale: it is an ordinary path that gains `/en-001` and then finds no page.
- Never localized: `/api/*`, `/_app/*`, `/assets/*`, `/signout`, `/signin/oidc`, `/signin/oidc/callback`, static files. The OIDC provider needs one fixed callback address, so the language is carried in the login transaction.
- The root layout derives the locale from the URL in a universal load, so a client-side navigation to another language re-renders in it. (A server-only layout load would not re-run.)
- The document carries `lang` and `dir` from the server, before any script runs.

## Catalogues

One flat JSON file per locale in `src/lib/messages/`: dotted keys, `{name}` placeholders, formatted with Unicode MessageFormat 2 (`@sveltia/i18n`). Inserted values are wrapped in bidi isolates, so a Latin service name cannot scramble an Arabic sentence. Fallback is the locale, then English, then the key.

## Adding a locale and equitable treatment (NFR-26, QUAL-40)

No region's language is second to a UK or US one. `en-001` is the machine-checked key source for the catalogue tests, not a privileged regional target: every shipped locale receives the same URL prefix routing, server-rendered `lang` and `dir` attributes, bidi isolation of interpolated values, code-label coverage, and automated WCAG 2.2 AA checks. `en-gb` and `en-us` follow the same rules as every other regional variant.

To add a locale `<language>-<region>` (lowercase, hyphenated, `-001` for a language-wide default):

1. Add `patient-administration-system-ui-with-svelte/src/lib/messages/<language>-<region>.json` containing every key and placeholder from `en-001.json`, translated without mixing forms of address.
2. Register the locale, its display name (in its own language), and text direction (`ltr` or `rtl`) in `src/lib/locales.ts`, and list it in the table above.
3. If introducing a new base language, add its default reminder wording to `patient-administration-system-with-rust/domain/src/communication/reminders/wording.rs` so the server's default messages match `spec/locales.md`.
4. Record the locale's form of address and review status in [`../governance/translation-review.md`](../governance/translation-review.md); mark it unreviewed until a fluent speaker signs it off.
5. Verify with `tests/unit/locale-names.test.ts`, `tests/unit/i18n.test.ts`, `tests/unit/code-labels.test.ts`, `tests/unit/catalogue-coverage.test.ts`, `tests/unit/translation-register.test.ts`, `tests/unit/locales.test.ts`, and `cargo test -p patient-administration-system-domain reminders`.

## Rules that are tests

| Rule | Test |
|---|---|
| Locale codes are well-formed; no bare two-letter name | `tests/unit/locale-names.test.ts` |
| Every locale has every key, no extras, the same placeholders, no empty string | `tests/unit/i18n.test.ts` |
| Nothing equals English unless allow-listed (names, and words that really are the same) | `tests/unit/i18n.test.ts` |
| No visible English outside `t()` in any Svelte template | `tests/unit/catalogue-coverage.test.ts` |
| URL, direction, language menu, browser language | `tests/unit/locales.test.ts`, `tests/e2e/locales.spec.ts` |

## Known gaps

- Text inside the Lily widgets that the widgets do not let us set (the data grid's and the board's own labels) may remain English in some languages.
- Appointment days and times in the portal, the staff calendar and the schedule are on the clinic's clock (`PAS_TIMEZONE`, as in the reminders), shown as `YYYY-MM-DD` and 24-hour `HH:MM`, not yet in each language's own date format. Other dates (suspected conditions) are formatted in UTC.
- Content written by administrators (message templates) exists in one language each (CAP-9).
- Right-to-left layout has been checked for overflow only, not by an Arabic reader.
- No `sitemap.xml` with `hreflang` alternates yet.
