# Contributing

## New here

1. Run it: [`INSTALL.md`](INSTALL.md), then the [first-appointment tutorial](docs/tutorials/first-appointment.md), which leaves you with something to look at.
2. Learn the words in the [glossary](spec/04-glossary.md), and why it is built this way in the [decision records](docs/decisions/index.md).
3. Read the map in [`AGENTS.md`](AGENTS.md); it is for people as much as for AI agents. [`docs/index.md`](docs/index.md) lists everything else by what you came to do.

### Good first tasks

Each is open in [`tasks.md`](tasks.md), needs no decision from anyone, and has a pattern in the code to copy.

| Task | What | Copy from |
|---|---|---|
| QUAL-28 | Turn one more `String` state into an enum checked against its CHECK constraint (about 25 lists are named in the task) | `string_enum!` in `src/models/states.rs`, `tests/qual28_state_lists_test.rs` |
| QUAL-34 | Declare the response type of one more REST route in the OpenAPI document | any handler with `body = ApiResponse<T>` |
| TSC-6 | `_lastUpdated` on one more FHIR search | `tests/tsc6_fhir_last_updated_test.rs` |
| Translation review | Read one locale's catalogue as a first-language speaker and record what you found | [`governance/translation-review.md`](governance/translation-review.md) |

Say which one you are taking in an issue, so two people do not do the same work.

## The specification decides behaviour

Read [`agents/spec-driven-development.md`](agents/spec-driven-development.md). A behavioural change is **one** change containing the spec edit, the code edit and the test edit. Open a task in [`tasks.md`](tasks.md) rather than silently rewriting a spec or code to match each other.

## Before you push

Rust (from the repository root):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                                   # no database needed
DATABASE_URL=… cargo test --workspace -- --ignored --test-threads=1   # needs PostgreSQL
cargo deny check
```

The UI (`patient-administration-system-ui-with-svelte`):

```sh
pnpm install && pnpm run check && pnpm run lint && pnpm test
MOCK_PORT=4191 KEYCLOAK_URL=http://localhost:8180 pnpm exec playwright test     # needs podman compose -f podman/compose.yml up -d
```

Documents: `python3 scripts/check-links.py`, `scripts/generate-status.sh --check`, `python3 scripts/generate-llms.py --check`, `python3 scripts/generate-schema-map.py --check`, and `python3 scripts/generate-faq-schema.py --check` (edit the generator scripts, never the generated files). Fast local checks: `just smoke`, `just changed`, and `just ci`.

## Rules that are tests

- Tests that need PostgreSQL are `#[ignore]`d and fail if run without `DATABASE_URL`. Never make a test skip silently.
- Every database column is classified in `governance/personal-data-inventory.csv`; add the row when you add the column.
- Every UI string goes through `t()` and exists in every locale. Locale codes are `<language>-<region>`, lowercase, never a bare two-letter code.
- A new UI route must be added to the accessibility audit.
- No `unsafe` in non-test code.
- A risk score may only add support; it must never reduce a slot or contact (NFR-11).

## Translations

Machine drafts are welcome; they must be marked unreviewed in [`governance/translation-review.md`](governance/translation-review.md). A first-language review is better than a new language.

## Licence

By contributing you agree your work is available under the licences in [`LICENSE.md`](LICENSE.md).
