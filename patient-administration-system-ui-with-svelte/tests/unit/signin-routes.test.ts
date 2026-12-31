// Exercise the complete route flow with a local identity-provider fixture. Each test has a new cookie jar.
import { generateKeyPairSync, createSign } from "node:crypto";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("$app/env/private", () => ({
  OIDC_ISSUER: "https://provider.test",
  OIDC_CLIENT_ID: "pas",
  OIDC_CLIENT_SECRET: "",
  OIDC_CLIENT_SECRET_FILE: "",
  OIDC_REDIRECT_URI: "",
  OIDC_SCOPES: "",
  OIDC_TENANT_ID: "",
  OIDC_IDP_HINT: "",
  OIDC_IDLE_MINUTES: "",
  OIDC_SESSION_HOURS: "",
  OIDC_END_SESSION: "true",
  OIDC_SESSION_STORE: "memory",
  PAS_TIMEZONE: "Europe/London",
  PAS_API_URL: "https://api.test",
}));
const { OIDC_COOKIE, OIDC_TX_COOKIE, resetOidcCaches } = await import("#lib/server/oidc-session.js");
const { sessions } = await import("#lib/server/session-store-instance.js");
const { GET: start } = await import("../../src/routes/signin/oidc/+server.js");
const { GET: finish } = await import("../../src/routes/signin/oidc/callback/+server.js");
const { POST: signout } = await import("../../src/routes/signout/+server.js");
const { handle, handleFetch } = await import("../../src/hooks.server.js");
const issuer = "https://provider.test";
const meta = {
  issuer,
  authorization_endpoint: issuer + "/login",
  token_endpoint: issuer + "/token",
  jwks_uri: issuer + "/keys",
  end_session_endpoint: issuer + "/logout",
};
const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
const key = { ...publicKey.export({ format: "jwk" }), kid: "current", use: "sig" };
const encode = (v: unknown) => Buffer.from(JSON.stringify(v)).toString("base64url");
function identity(nonce: string) {
  const header = encode({ alg: "RS256", kid: key.kid });
  const body = encode({ iss: issuer, sub: "test", aud: "pas", nonce, exp: Math.floor(Date.now() / 1000) + 300 });
  const data = header + "." + body;
  return data + "." + createSign("RSA-SHA256").update(data).sign(privateKey, "base64url");
}

beforeEach(() => {
  resetOidcCaches();
  vi.spyOn(console, "warn").mockImplementation(() => {});
});
afterEach(() => {
  vi.restoreAllMocks();
});

function browser() {
  const cookies = new Map<string, string>();
  const url = new URL("https://ui.test/cy-001/signin/oidc?return=/home");
  const fetch = vi.fn(async () => Response.json(meta));
  const event = { cookies, url, fetch, locals: { locale: "cy-001" } };
  return {
    event,
    async begin() {
      const redirect = await Promise.resolve(start(event as never)).catch((e) => e);
      expect(redirect.status).toBe(303);
      const params = new URL(redirect.location).searchParams;
      expect(cookies.has(OIDC_TX_COOKIE)).toBe(true);
      expect(params.get("code_challenge_method")).toBe("S256");
      event.url = new URL("/signin/oidc/callback?state=" + params.get("state"), url);
      return params.get("nonce")!;
    },
  };
}

it("binds a sign-in to the browser, refreshes rotated keys and ends the session at sign-out", async () => {
  const { event, begin } = browser();
  const nonce = await begin();
  event.url.searchParams.set("code", "test");
  const idToken = identity(nonce);
  event.fetch
    .mockResolvedValueOnce(Response.json({ access_token: "access", id_token: idToken }))
    .mockResolvedValueOnce(Response.json({ keys: [{ ...key, kid: "old" }] }))
    .mockResolvedValueOnce(Response.json({ keys: [key] }));
  await expect(finish(event as never)).rejects.toMatchObject({ status: 303, location: "/cy-001/home" });
  expect(event.cookies.has(OIDC_TX_COOKIE)).toBe(false);
  const id = event.cookies.get(OIDC_COOKIE);
  const oidc = await sessions().get(id);
  expect(oidc?.user.sub).toBe("test");
  await expect(finish(event as never)).rejects.toMatchObject({ status: 303, location: "/cy-001/signin?error=failed" });
  const out = { ...event, locals: { ...event.locals, oidc } };
  await expect(signout(out as never)).rejects.toMatchObject({
    status: 303,
    location: expect.stringContaining(issuer + "/logout?"),
  });
  expect(event.cookies.has(OIDC_COOKIE)).toBe(false);
  expect(await sessions().get(id)).toBeNull();
  await expect(signout(event as never)).rejects.toMatchObject({ location: "/cy-001/signin" });
});

it.each(["denied", "missing code", "no identity"])(
  "fails closed on %s and remembers the reader's language",
  async (reason) => {
    const { event, begin } = browser();
    await begin();
    event.locals.locale = "en-001";
    if (reason === "denied") event.url.searchParams.set("error", "access_denied");
    if (reason === "no identity") {
      event.url.searchParams.set("code", "test");
      event.fetch.mockResolvedValueOnce(Response.json({ access_token: "access" }));
    }
    const suffix = reason === "denied" ? "denied" : "failed";
    await expect(finish(event as never)).rejects.toMatchObject({ location: "/cy-001/signin?error=" + suffix });
    expect(event.cookies.size).toBe(0);
  },
);

it("lets a person finish signing in however many others have started", async () => {
  const { event, begin } = browser();
  const nonce = await begin();
  for (let i = 0; i < 10_001; i++) {
    const other = { cookies: new Map(), url: new URL("https://ui.test/signin/oidc"), fetch: event.fetch, locals: {} };
    await Promise.resolve(start(other as never)).catch(() => {});
  }
  event.url.searchParams.set("code", "test");
  event.fetch
    .mockResolvedValueOnce(Response.json({ access_token: "access", id_token: identity(nonce) }))
    .mockResolvedValueOnce(Response.json({ keys: [key] }));
  await expect(finish(event as never)).rejects.toMatchObject({ status: 303, location: "/cy-001/home" });
});

it("refuses a sign-in that another browser started, a stale one and a damaged one", async () => {
  const mine = browser();
  await mine.begin();
  const theirs = browser();
  await theirs.begin();
  mine.event.url = theirs.event.url;
  await expect(finish(mine.event as never)).rejects.toMatchObject({ location: "/cy-001/signin?error=failed" });

  vi.useFakeTimers({ toFake: ["Date"] });
  try {
    const late = browser();
    await late.begin();
    vi.setSystemTime(Date.now() + 10 * 60 * 1000 + 1);
    await expect(finish(late.event as never)).rejects.toMatchObject({ location: "/cy-001/signin?error=failed" });
  } finally {
    vi.useRealTimers();
  }

  for (const cookie of ["", "not json", encode({ state: "x" }), encode(null)]) {
    const { event, begin } = browser();
    await begin();
    event.cookies.set(OIDC_TX_COOKIE, cookie);
    await expect(finish(event as never)).rejects.toMatchObject({ location: "/cy-001/signin?error=failed" });
  }
});

it("logs only the provider errors it knows", async () => {
  for (const [sent, logged] of [
    ["login_required", "login_required"],
    ["x\nsign-in accepted for admin", "unrecognised"],
  ]) {
    const { event, begin } = browser();
    await begin();
    event.url.searchParams.set("error", sent!);
    await expect(finish(event as never)).rejects.toMatchObject({ location: "/cy-001/signin?error=failed" });
    expect(console.warn).toHaveBeenLastCalledWith("oidc sign-in refused: provider error " + logged);
  }
});

it("gives up on a provider that accepts the call and never answers", async () => {
  const { event } = browser();
  const timeout = vi.spyOn(AbortSignal, "timeout").mockImplementation(() => AbortSignal.abort(new Error("time is up")));
  event.fetch.mockImplementation(
    ((_url: string, init?: RequestInit) =>
      new Promise((_, reject) => {
        if (init?.signal?.aborted) reject(init.signal.reason);
      })) as never,
  );
  await expect(start(event as never)).rejects.toMatchObject({ location: "/cy-001/signin?error=unavailable" });
  expect(timeout).toHaveBeenCalledWith(8_000);
}, 3_000);

it("returns to sign-in if discovery fails", async () => {
  const { event } = browser();
  event.fetch.mockRejectedValueOnce(new Error("offline"));
  await expect(start(event as never)).rejects.toMatchObject({ location: "/cy-001/signin?error=unavailable" });
  expect(event.cookies.size).toBe(0);
});

it.each([400, 503])("refresh status %i leaves expired credentials unusable", async (status) => {
  const { event } = browser();
  const session = await sessions().createSession({
    accessToken: "expired",
    refreshToken: "refresh",
    expiresInSeconds: -1,
    sessionSeconds: 300,
    claims: { sub: "test", iss: issuer, aud: "pas", exp: 0 },
  });
  event.cookies.set(OIDC_COOKIE, session.id);
  event.fetch
    .mockResolvedValueOnce(Response.json(meta))
    .mockResolvedValueOnce(Response.json({ error: "invalid_grant" }, { status }));
  const url = new URL("https://ui.test/en-001/home");
  const request = new Request(url, { headers: { "x-request-id": "abc" } });
  const response = await handle({
    event: { ...event, url, request } as never,
    resolve: async (_, options) => {
      const html = await options!.transformPageChunk!({ html: '<html lang="%lang%">%jsonld%</html>', done: true });
      return new Response(html);
    },
  });
  expect(await response.text()).toContain('lang="en-001"');
  expect(event.locals).toMatchObject({ oidc: null });
  expect(event.cookies.has(OIDC_COOKIE)).toBe(status === 503);
  if (status === 503) expect(event.locals).toMatchObject({ signInFault: true });
  await sessions().delete(session.id);
  const forwarded = await handleFetch({
    event: event as never,
    request: new Request("https://api.test/api/work-items"),
    fetch: async (input) => new Response((input as Request).headers.get("x-request-id")),
  });
  expect(await forwarded.text()).toBe("abc");
});
