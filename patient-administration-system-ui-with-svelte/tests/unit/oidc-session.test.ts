// @vitest-environment node
// Sessions in memory, logins in flight, token refresh, and the provider caches (QUAL-19).
import { createSign, generateKeyPairSync } from "node:crypto";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  OidcStore,
  TX_TTL_MS,
  accessTokenFor,
  buildSession,
  displayName,
  openTransaction,
  providerMetadata,
  resetOidcCaches,
  rolesOf,
  sealTransaction,
  signingKeys,
  type OidcSession,
} from "#lib/server/oidc-session.js";
import { MemorySessionStore, type SessionStore } from "#lib/server/session-store.js";
import type { IdTokenClaims, OidcConfig, ProviderMetadata } from "#lib/server/oidc.js";

const CLAIMS: IdTokenClaims = {
  iss: "i",
  sub: "kc-1",
  aud: "a",
  exp: 0,
  preferred_username: "ada",
  realm_access: { roles: ["staff"] },
};
const NEW = { accessToken: "at", refreshToken: "rt", sessionSeconds: 3600, claims: CLAIMS };
const TX = { state: "s", nonce: "n", verifier: "v", returnTo: "/", redirectUri: "r", locale: "en-001" };

function clocked(idleSeconds = 0, maxEntries = 10_000) {
  const clock = { t: 1_800_000_000_000 };
  return { clock, store: new OidcStore(() => clock.t, maxEntries, idleSeconds) };
}

describe("claims", () => {
  it("take roles from `roles`, else Keycloak's realm roles, else none", () => {
    expect(rolesOf({ ...CLAIMS, roles: ["admin"] })).toEqual(["admin"]);
    expect(rolesOf(CLAIMS)).toEqual(["staff"]);
    expect(rolesOf({ ...CLAIMS, realm_access: undefined })).toEqual([]);
  });

  it("name a person by name, then username, email, subject", () => {
    expect(displayName({ ...CLAIMS, name: "Ada Lovelace" })).toBe("Ada Lovelace");
    expect(displayName(CLAIMS)).toBe("ada");
    expect(displayName({ ...CLAIMS, preferred_username: undefined, email: "a@x" })).toBe("a@x");
    expect(displayName({ ...CLAIMS, preferred_username: undefined })).toBe("kc-1");
  });

  it("keep a person id only when it is a string", () => {
    expect(buildSession({ ...NEW, claims: { ...CLAIMS, person_id: "p-1" } }, 0).user.personId).toBe("p-1");
    expect(buildSession({ ...NEW, claims: { ...CLAIMS, person_id: 7 as never } }, 0).user.personId).toBeUndefined();
  });
});

describe("a login in flight", () => {
  it("is read back for its own state, and not after its ten minutes", () => {
    const cookie = sealTransaction(TX, 1000);
    expect(openTransaction(cookie, "s", 1000)).toEqual({ ...TX, expiresAt: 1000 + TX_TTL_MS });
    expect(openTransaction(cookie, "s", 999 + TX_TTL_MS)).not.toBeNull();
    expect(openTransaction(cookie, "s", 1000 + TX_TTL_MS)).toBeNull();
    expect(openTransaction(cookie, "t", 1000)).toBeNull();
    expect(openTransaction(undefined, "s")).toBeNull();
    expect(openTransaction(sealTransaction({ ...TX, state: "" }, 1000), "", 1000)).toBeNull();
  });

  it("is refused when a part is missing, and never leads to another site", () => {
    for (const field of ["nonce", "verifier", "returnTo", "redirectUri", "locale"]) {
      const cookie = sealTransaction({
        ...TX,
        [field]: 7 as never,
        ...(field === "returnTo" ? { returnTo: [] as never } : {}),
      });
      expect(openTransaction(cookie, "s")).toBeNull();
    }
    expect(openTransaction(sealTransaction({ ...TX, returnTo: "//evil.test" }), "s")?.returnTo).toBe("/");
  });

  it("fits in a cookie however long the address to return to", () => {
    const long = sealTransaction({ ...TX, returnTo: "/" + "x".repeat(9_000) });
    expect(long.length).toBeLessThan(3_500);
    expect(openTransaction(long, "s")?.returnTo).toBe("/");
    expect(sealTransaction({ ...TX, returnTo: "/" + "x".repeat(1_499) }).length).toBeLessThan(3_500);
  });
});

describe("OidcStore", () => {
  it("ends a session at its hard end", () => {
    const { clock, store } = clocked();
    const s = store.createSession(NEW);
    expect(store.get(s.id)?.user.roles).toEqual(["staff"]);
    clock.t += 3600 * 1000;
    expect(store.get(s.id)).toBeNull();
    expect(store.get(null)).toBeNull();
  });

  it("ends an idle session, remembers why once, and use keeps it alive", () => {
    const { clock, store } = clocked(60);
    const s = store.createSession(NEW);
    clock.t += 59_000;
    expect(store.get(s.id)).not.toBeNull();
    clock.t += 59_000;
    expect(store.get(s.id)).not.toBeNull();
    clock.t += 60_000;
    expect(store.get(s.id)).toBeNull();
    expect(store.endedIdle(s.id)).toBe(true);
    expect(store.endedIdle(s.id)).toBe(false);
  });

  it("keeps memory bounded by dropping the oldest", () => {
    const { store } = clocked(0, 3);
    const ids = Array.from({ length: 5 }, () => store.createSession(NEW).id);
    expect(store.size).toBe(3);
    expect(store.get(ids[0])).toBeNull();
    expect(store.get(ids[4])).not.toBeNull();
  });

  it("clears out what has expired when something new arrives", () => {
    const { clock, store } = clocked();
    store.createSession(NEW);
    clock.t += 3600 * 1000;
    store.createSession(NEW);
    expect(store.size).toBe(1);
  });

  it("deletes a session at once", () => {
    const { store } = clocked();
    const s = store.createSession(NEW);
    store.delete(s.id);
    expect(store.get(s.id)).toBeNull();
  });
});

const META: ProviderMetadata = {
  issuer: "https://idp",
  authorization_endpoint: "a",
  token_endpoint: "https://idp/token",
  jwks_uri: "https://idp/keys",
};
const CFG: OidcConfig = { issuer: "https://idp", clientId: "c", scopes: "openid" };

describe("accessTokenFor", () => {
  let mem: OidcStore;
  let store: SessionStore;
  let clock: { t: number };
  beforeEach(() => {
    ({ clock, store: mem } = clocked());
    store = new MemorySessionStore(mem);
  });
  const deps = (fetchFn: typeof fetch) => ({ fetchFn, cfg: CFG, meta: META, now: () => clock.t });

  it("uses a token that is not about to expire, without asking the provider", async () => {
    const s = mem.createSession({ ...NEW, expiresInSeconds: 300 });
    const f = vi.fn() as unknown as typeof fetch;
    await expect(accessTokenFor(store, s, deps(f))).resolves.toBe("at");
    expect(f).not.toHaveBeenCalled();
  });

  it("refreshes one that is, and keeps the new tokens", async () => {
    const s = mem.createSession({ ...NEW, expiresInSeconds: 20 });
    const save = vi.spyOn(store, "save");
    const f = vi.fn(
      async () => new Response(JSON.stringify({ access_token: "at2", refresh_token: "rt2", expires_in: 600 })),
    ) as unknown as typeof fetch;
    await expect(accessTokenFor(store, s, deps(f))).resolves.toBe("at2");
    expect(s.refreshToken).toBe("rt2");
    expect(s.accessExpiresAt).toBe(clock.t + 600_000);
    expect(save).toHaveBeenCalledWith(s);
  });

  it("keeps the old refresh token, and assumes five minutes, when the provider sends neither", async () => {
    const s = mem.createSession({ ...NEW, expiresInSeconds: 20 });
    const f = vi.fn(async () => new Response(JSON.stringify({ access_token: "at2" }))) as unknown as typeof fetch;
    await expect(accessTokenFor(store, s, deps(f))).resolves.toBe("at2");
    expect(s.refreshToken).toBe("rt");
    expect(s.accessExpiresAt).toBe(clock.t + 300_000);
  });

  it("signs the person out when it cannot refresh", async () => {
    const noRefresh = mem.createSession({ ...NEW, refreshToken: undefined, expiresInSeconds: 0 });
    await expect(accessTokenFor(store, noRefresh, deps(vi.fn() as unknown as typeof fetch))).resolves.toBeNull();
    expect(mem.get(noRefresh.id)).toBeNull();

    const refused = mem.createSession({ ...NEW, expiresInSeconds: 0 });
    const f = vi.fn(async () => new Response("{}", { status: 400 })) as unknown as typeof fetch;
    await expect(accessTokenFor(store, refused, deps(f))).resolves.toBeNull();
    expect(mem.get(refused.id)).toBeNull();
  });

  // FND-40: a fault at the provider is not a refusal.
  it("keeps the session through a fault, and asks again at the next request", async () => {
    const s = mem.createSession({ ...NEW, expiresInSeconds: 20 });
    let up = false;
    const f = vi.fn(async () =>
      up ? new Response(JSON.stringify({ access_token: "at2" })) : new Response("", { status: 503 }),
    ) as unknown as typeof fetch;
    await expect(accessTokenFor(store, s, deps(f)), "its token is still good").resolves.toBe("at");
    clock.t += 20_000;
    await expect(accessTokenFor(store, s, deps(f)), "and now it has run out").rejects.toMatchObject({
      code: "token_endpoint",
    });
    expect(mem.get(s.id)).not.toBeNull();
    up = true;
    await expect(accessTokenFor(store, s, deps(f))).resolves.toBe("at2");
  });

  it("refreshes once for ten requests at the same time", async () => {
    const s = mem.createSession({ ...NEW, expiresInSeconds: 20 });
    const f = vi.fn(
      async () => new Response(JSON.stringify({ access_token: "at2", refresh_token: "rt2" })),
    ) as unknown as typeof fetch;
    const tokens = await Promise.all(Array.from({ length: 10 }, () => accessTokenFor(store, s, deps(f))));
    expect(new Set(tokens)).toEqual(new Set(["at2"]));
    expect(f).toHaveBeenCalledTimes(1);
  });
});

// FND-41: the roles are the ones the provider names now, not at sign-in.
describe("roles at a refresh", () => {
  const KEYS = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const JWK = { ...KEYS.publicKey.export({ format: "jwk" }), kid: "k1", use: "sig" };
  const { clock, store: mem } = clocked();
  const store = new MemorySessionStore(mem);
  const idToken = (claims: Record<string, unknown>) => {
    const part = (o: unknown) => Buffer.from(JSON.stringify(o)).toString("base64url");
    const signed = `${part({ alg: "RS256", kid: "k1" })}.${part({ iss: META.issuer, aud: "c", sub: "kc-1", exp: clock.t / 1000 + 300, ...claims })}`;
    return `${signed}.${createSign("RSA-SHA256").update(signed).sign(KEYS.privateKey).toString("base64url")}`;
  };
  const refreshedWith = async (token: string) => {
    resetOidcCaches();
    const s = mem.createSession({ ...NEW, expiresInSeconds: 0 });
    const f = vi.fn(async (url: string) =>
      Response.json(url === META.jwks_uri ? { keys: [JWK] } : { access_token: "at2", id_token: token }),
    ) as unknown as typeof fetch;
    const got = await accessTokenFor(store, s, { fetchFn: f, cfg: CFG, meta: META, now: () => clock.t });
    return { got, roles: s.user.roles, stored: mem.get(s.id) };
  };

  it("drop a role that was taken away", async () => {
    const { got, roles, stored } = await refreshedWith(idToken({ realm_access: { roles: ["patient"] } }));
    expect(got).toBe("at2");
    expect(roles).toEqual(["patient"]);
    expect(stored?.user.roles).toEqual(["patient"]);
  });

  // FND-183: the provider may take each refresh token only once, so the new one is kept whatever happens next.
  it("keep the new refresh token when the provider's keys cannot be read", async () => {
    resetOidcCaches();
    const s = mem.createSession({ ...NEW, expiresInSeconds: 0 });
    let up = false;
    const sent: string[] = [];
    const f = vi.fn(async (url: string, init?: RequestInit) => {
      if (url === META.jwks_uri) return up ? Response.json({ keys: [JWK] }) : new Response("", { status: 503 });
      sent.push(new URLSearchParams(String(init?.body)).get("refresh_token")!);
      return Response.json({ access_token: "at2", refresh_token: `rt${sent.length + 1}`, id_token: idToken({}) });
    }) as unknown as typeof fetch;
    const deps = { fetchFn: f, cfg: CFG, meta: META, now: () => clock.t };
    await expect(accessTokenFor(store, s, deps)).rejects.toBeTruthy();
    expect(mem.get(s.id)?.refreshToken).toBe("rt2");
    up = true;
    await expect(accessTokenFor(store, s, deps)).resolves.toBe("at2");
    expect(sent).toEqual(["rt", "rt2"]);
  });

  it("end the session when the answer is about somebody else, or is not signed by the provider", async () => {
    const good = idToken({});
    for (const bad of [idToken({ sub: "kc-2" }), good.slice(0, -8) + "AAAAAAAA", "not a token"]) {
      const { got, stored } = await refreshedWith(bad);
      expect(got).toBeNull();
      expect(stored).toBeNull();
    }
  });
});

describe("provider caches", () => {
  beforeEach(() => resetOidcCaches());

  it("read the metadata once per ten minutes per issuer", async () => {
    const f = vi.fn(async () => new Response(JSON.stringify(META))) as unknown as typeof fetch;
    await providerMetadata(f, "https://idp", 0);
    await providerMetadata(f, "https://idp", 9 * 60_000);
    expect(f).toHaveBeenCalledTimes(1);
    await providerMetadata(f, "https://idp", 10 * 60_000);
    expect(f).toHaveBeenCalledTimes(2);
  });

  it("re-read the keys on demand, for a key rotated since", async () => {
    const f = vi.fn(async () => new Response(JSON.stringify({ keys: [] }))) as unknown as typeof fetch;
    await signingKeys(f, META, false, 0);
    await signingKeys(f, META, false, 1000);
    expect(f).toHaveBeenCalledTimes(1);
    await signingKeys(f, META, true, 2000);
    expect(f).toHaveBeenCalledTimes(2);
  });
});

// The memory store as the asynchronous interface the hooks use.
describe("MemorySessionStore", () => {
  it("passes through to the in-process store", async () => {
    const { store: mem } = clocked(60);
    const store = new MemorySessionStore(mem);
    store.setIdleSeconds(0);
    const s: OidcSession = await store.createSession(NEW);
    await expect(store.get(s.id)).resolves.toBe(s);
    await store.save(s);
    await expect(store.endedIdle(s.id)).resolves.toBe(false);
    await store.delete(s.id);
    await expect(store.get(s.id)).resolves.toBeNull();
  });
});
