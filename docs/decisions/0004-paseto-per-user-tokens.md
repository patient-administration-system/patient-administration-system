# 4. Per-user API tokens are PASETO v4.public, verified offline

**Status.** In force since 2026-10-18 (DTAC-4). Opt-in: `PAS_REQUIRE_AUTH=true` makes it mandatory, and every real deployment should set it.

**Decision.** A caller presents a short-lived PASETO v4.public token (Ed25519). The API verifies it offline against a published key set that it reloads on a timer, using the `authentication-verifier` crate. The audit user is the token's verified subject; a client-supplied `X-User-Id` is discarded (NFR-16), and so are a person's own `X-User-Ip` and `X-User-Agent` (NFR-44). What a caller may do is decided from the token's attributes.

**Why.**

- Before it, the API trusted one shared token and recorded whatever user id the caller sent, which "cannot say who cancelled an appointment" (`src/api/rest/user_auth.rs`). The NHS DTAC self-assessment needs a trustworthy audit user.
- Verifying offline means the API does not call the identity provider on every request, and an outage there does not stop a signed-in session's calls.
- A PASETO version fixes its algorithm, so there is no algorithm field for a caller to choose ([`governance/cryptography-inventory.md`](../../governance/cryptography-inventory.md)).

**What follows.** Someone must run a token issuer and keep its private key in a secret store; `pas-token-issuer` and `scripts/dev-auth.sh` are for development. A service token (`svc=true`) may do anything today; a scope per integration is open (TSC-5). There is no post-quantum PASETO, so signatures wait for the standards (PQC-4).

**Not recorded.** A written comparison with JWT or with opaque tokens checked at the identity provider.
