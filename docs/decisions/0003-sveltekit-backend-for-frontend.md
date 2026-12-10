# 3. The UI is a SvelteKit backend-for-frontend; the browser holds no token

**Status.** In force.

**Decision.** The patient and staff UI is SvelteKit with a server (`adapter-node`). The browser holds only an opaque, httpOnly `__Host-` session cookie. ID, access and refresh tokens, and the bearer token for the PAS API, stay on the SvelteKit server ([`spec/08-architecture.md`](../../spec/08-architecture.md)). Each page and form action checks the role itself; navigation only hides links.

**Why.**

- A token in a browser can be read by any script that runs there. Keeping tokens on the server means a fault in a page cannot hand over a credential for the API.
- The stack (SvelteKit 3, Svelte 5, TypeScript strict, Vitest, Playwright, the Lily Design System) is the reference project's (UI-1 in [`tasks.md`](../../tasks.md)), so its accessibility and locale tests carried over.
- A patient's person id comes from the verified ID token, never from the URL (UI-2), which only a server can guarantee.

**What follows.** The UI's server is a trusted service to the API: it calls for every user from one address and names the person it acts for (`X-On-Behalf-Of`, NFR-16). So the API's per-address lockout must stay off behind it, and the audit log holds no address for UI users (open question 24). The strict content security policy forbids inline styles and scripts. A phone app cannot reuse this server as it stands (open question 20).

**Not recorded.** A comparison with other UI frameworks.
