# 1. The API is Rust on Axum, with the `axa` crates

**Status.** In force.

**Decision.** The server and the operator pages are Rust (edition 2024, a pinned toolchain) on Axum 0.8, with the `axa` family of crates for settings, problems, rate limits, cursors and tests. `unsafe` is forbidden outside tests, and `unwrap`, `expect` and `dbg!` are denied in production code (`[workspace.lints]`, NFR-8, QUAL-12).

**Why.**

- The project follows the stack of a reference monorepo so that habits and tooling carry over ([`plan.md`](../../plan.md) §2, "Stack parity").
- The operator pages moved from Loco to plain Axum on `axa` on 2026-11-05 at the maintainer's request (LOCO-1 in [`tasks.md`](../../tasks.md)). The recorded effect: `loco-rs` left the lock file and with it the last unmaintained dependency that `deny.toml` had to excuse.
- A panic in a booking or an admission is a safety matter here, which is why the lints and the checked-arithmetic rules ([`spec/rust-checked-arithmetic/index.md`](../../spec/rust-checked-arithmetic/index.md)) are enforced by the build and not left to review.

**What follows.** One toolchain pin that CI asserts; `cargo deny` on every push; an MSRV two releases behind the pin. Contributors need Rust, and compile times are long on a first build.

**Not recorded.** Why Rust was chosen for the first version, before this repository's history begins.
