// OIDC logins (HD-12). The signed-in sessions (tokens) are stored here, on the server: the browser holds only an
// opaque, random, httpOnly cookie id. A login in flight (state, nonce, PKCE verifier) is kept by the browser that
// started it, in a short-lived httpOnly cookie, so the server stores nothing for a visitor who has not signed in
// and nobody can use up a store that others need (FND-166).
//
// One process, in memory. That is deliberate for now: a restart signs everyone
// out (they sign in again with one click), and with several front-end replicas a
// shared store (or sticky sessions) is required — stated in the operations guide.
// Pure and clock-injectable, so it is unit-tested without a server.

import {
  OidcError,
  fetchJwks,
  discover,
  randomToken,
  refreshTokens,
  verifyIdToken,
  type IdTokenClaims,
  type IdTokenExpectation,
  type Jwk,
  type OidcConfig,
  type ProviderMetadata,
  safeReturnPath,
} from "./oidc";

import type { SessionStore } from "./session-store";

type FetchFn = typeof fetch;

/** The httpOnly cookie that names an OIDC session (host-locked via `__Host-`). */
export const OIDC_COOKIE = "__Host-pas_oidc";
/**
 * The short-lived cookie that holds a login in flight and binds its callback to the browser that started it. The
 * `__Host-` prefix stops any other site, a sibling domain included, from setting it.
 */
export const OIDC_TX_COOKIE = "__Host-pas_oidc_tx";

/** Cookie attributes: httpOnly, Secure, host-locked, sent on top-level navigations. */
export const OIDC_COOKIE_OPTIONS = {
  path: "/",
  httpOnly: true,
  secure: true,
  sameSite: "lax",
} as const;

/** How long a login may take between redirect and callback. */
export const TX_TTL_MS = 10 * 60 * 1000;

/** A login in flight. The callback deletes the cookie that holds it, and the provider takes its code once. */
export interface LoginTransaction {
  state: string;
  nonce: string;
  verifier: string;
  returnTo: string;
  redirectUri: string;
  /** The reader's UI locale, for the redirect back with an error. */
  locale: string;
  expiresAt: number;
}

/** The longest return path kept: a browser drops a cookie over 4 KB, and the sign-in with it. */
const MAX_RETURN_TO = 1_500;

/** The cookie value for a login started at `now`. */
export function sealTransaction(tx: Omit<LoginTransaction, "expiresAt">, now = Date.now()): string {
  const returnTo = tx.returnTo.length > MAX_RETURN_TO ? "/" : tx.returnTo;
  return Buffer.from(JSON.stringify({ ...tx, returnTo, expiresAt: now + TX_TTL_MS })).toString("base64url");
}

/** The login a cookie holds; `null` when it is for another `state`, has expired or is not one we wrote. */
export function openTransaction(cookie: string | undefined, state: string, now = Date.now()): LoginTransaction | null {
  if (!cookie || !state) return null;
  let tx: Partial<LoginTransaction> | null;
  try {
    tx = JSON.parse(Buffer.from(cookie, "base64url").toString("utf8")) as Partial<LoginTransaction> | null;
  } catch {
    return null;
  }
  if (!tx || typeof tx !== "object" || tx.state !== state) return null;
  for (const field of ["nonce", "verifier", "returnTo", "redirectUri", "locale"] as const) {
    if (typeof tx[field] !== "string") return null;
  }
  if (typeof tx.expiresAt !== "number" || tx.expiresAt <= now) return null;
  // The browser held it meanwhile, so the path is checked again.
  return { ...(tx as LoginTransaction), returnTo: safeReturnPath(tx.returnTo) };
}

/** A signed-in session. Server-side only. */
export interface OidcSession {
  id: string;
  accessToken: string;
  refreshToken?: string;
  idToken?: string;
  /** When the access token expires, in ms since the epoch. */
  accessExpiresAt: number;
  /** The session's hard end, in ms since the epoch. */
  expiresAt: number;
  /** When the session was last used, in ms since the epoch (for the idle timeout). */
  lastSeenAt: number;
  user: { sub: string; name: string; email?: string; roles: string[]; personId?: string };
}

/** The display name of the person behind a set of ID-token claims. */
export function displayName(c: IdTokenClaims): string {
  return c.name || c.preferred_username || c.email || c.sub;
}

/** What a new session is made from. */
export interface NewSession {
  accessToken: string;
  refreshToken?: string;
  idToken?: string;
  expiresInSeconds?: number;
  sessionSeconds: number;
  claims: IdTokenClaims;
}

/** Roles from the `roles` claim, else Keycloak's `realm_access.roles`. */
export function rolesOf(c: IdTokenClaims): string[] {
  if (Array.isArray(c.roles)) return c.roles;
  const r = c.realm_access?.roles;
  return Array.isArray(r) ? r : [];
}

/** A new session as of `t` (ms since the epoch): a random id, the tokens, the person. */
export function buildSession(p: NewSession, t: number): OidcSession {
  return {
    id: randomToken(32),
    accessToken: p.accessToken,
    refreshToken: p.refreshToken,
    idToken: p.idToken,
    accessExpiresAt: t + (p.expiresInSeconds ?? 300) * 1000,
    expiresAt: t + p.sessionSeconds * 1000,
    lastSeenAt: t,
    user: userOf(p.claims),
  };
}

/** The person a set of ID-token claims describes. */
function userOf(claims: IdTokenClaims): OidcSession["user"] {
  return {
    sub: claims.sub,
    name: displayName(claims),
    email: claims.email,
    roles: rolesOf(claims),
    personId: typeof claims.person_id === "string" ? claims.person_id : undefined,
  };
}

export class OidcStore {
  private sessions = new Map<string, OidcSession>();
  /** Sessions that ended because they sat idle (remembered briefly, to tell the person why). */
  private idleEnded = new Set<string>();
  private idleMs: number;

  constructor(
    private readonly now: () => number = Date.now,
    private readonly maxEntries = 10_000,
    idleSeconds = 0,
  ) {
    this.idleMs = idleSeconds * 1000;
  }

  /** Sign a session out after this many idle seconds; `0` turns the idle timeout off (RG-2). */
  setIdleSeconds(seconds: number): void {
    this.idleMs = Math.max(0, seconds) * 1000;
  }

  /** Whether this session id ended because it was idle; asking forgets it. */
  endedIdle(id: string | null | undefined): boolean {
    return id ? this.idleEnded.delete(id) : false;
  }

  private sweep(): void {
    const t = this.now();
    for (const [k, v] of this.sessions) if (v.expiresAt <= t) this.sessions.delete(k);
    // Bounded memory: drop the oldest (insertion order) beyond the cap.
    while (this.sessions.size > this.maxEntries) this.sessions.delete(this.sessions.keys().next().value as string);
  }

  /** Create a session; returns it (its `id` goes in the cookie). */
  createSession(p: NewSession): OidcSession {
    const session = buildSession(p, this.now());
    this.sessions.set(session.id, session);
    this.sweep(); // after the insert, so the cap holds exactly
    return session;
  }

  /** The live session for a cookie value, or `null`. */
  get(id: string | null | undefined): OidcSession | null {
    if (!id) return null;
    const s = this.sessions.get(id);
    if (!s) return null;
    const t = this.now();
    if (s.expiresAt <= t) {
      this.sessions.delete(id);
      return null;
    }
    if (this.idleMs > 0 && t - s.lastSeenAt >= this.idleMs) {
      this.sessions.delete(id);
      this.idleEnded.add(id);
      while (this.idleEnded.size > 1000) this.idleEnded.delete(this.idleEnded.values().next().value as string);
      return null;
    }
    s.lastSeenAt = t;
    return s;
  }

  /** The session as stored, without marking it used. */
  read(id: string): OidcSession | null {
    return this.sessions.get(id) ?? null;
  }

  delete(id: string | null | undefined): void {
    if (id) this.sessions.delete(id);
  }

  get size(): number {
    return this.sessions.size;
  }
}

/** The process-wide store. */
export const oidcStore = new OidcStore();

/** Refresh a little before the access token expires. */
export const REFRESH_MARGIN_MS = 30_000;

/** Refreshes in flight in this process, by session: whoever comes second waits for the first one's answer. */
const refreshing = new Map<string, Promise<string | null>>();

interface RefreshDeps {
  fetchFn: FetchFn;
  cfg: OidcConfig;
  meta: ProviderMetadata;
  now?: () => number;
  /** Waits before asking the store again whether another replica has finished. */
  wait?: (ms: number) => Promise<void>;
}

/**
 * A usable access token for the session, refreshing it when it is about to expire.
 *
 * `null` when the provider refused the refresh, or there is nothing to refresh with: the session is ended and the
 * person is signed out. A fault at the provider is not a refusal (FND-40): the session stays, and the token it has is
 * returned while that is still good; after that {@link OidcError} is thrown, and the next request tries again.
 *
 * One refresh runs at a time for each session, in this process and, with a shared store, in all of them.
 */
export async function accessTokenFor(
  store: SessionStore,
  session: OidcSession,
  deps: RefreshDeps,
): Promise<string | null> {
  const now = deps.now ?? Date.now;
  if (session.accessExpiresAt - REFRESH_MARGIN_MS > now()) return session.accessToken;
  let running = refreshing.get(session.id);
  if (!running) {
    running = refreshOnce(store, session, deps, now).finally(() => refreshing.delete(session.id));
    refreshing.set(session.id, running);
  }
  try {
    const token = await running;
    if (token !== null) await adopt(store, session);
    return token;
  } catch (e) {
    if (session.accessExpiresAt > now()) return session.accessToken;
    throw e;
  }
}

/** Take what a refresh stored into this request's own copy of the session. */
async function adopt(store: SessionStore, session: OidcSession): Promise<void> {
  const stored = await store.read(session.id);
  if (stored && stored !== session) Object.assign(session, stored, { lastSeenAt: session.lastSeenAt });
}

const WAIT_MS = 100;
/** How long one refresh may hold the session's lock in a shared store. */
export const REFRESH_LOCK_MS = 10_000;

async function refreshOnce(
  store: SessionStore,
  session: OidcSession,
  deps: RefreshDeps,
  now: () => number,
): Promise<string | null> {
  const wait = deps.wait ?? ((ms: number) => new Promise<void>((done) => setTimeout(done, ms)));
  for (let waited = 0; !(await store.lockRefresh(session.id)); waited += WAIT_MS) {
    // Another replica is refreshing. Its answer is in the store when it is done.
    if (waited >= REFRESH_LOCK_MS) throw new OidcError("token_endpoint", "another refresh did not finish");
    await wait(WAIT_MS);
  }
  try {
    const current = await store.read(session.id);
    if (!current) return null; // signed out meanwhile
    if (current.accessExpiresAt - REFRESH_MARGIN_MS > now()) return current.accessToken;
    if (!current.refreshToken) {
      await store.delete(current.id);
      return null;
    }
    try {
      const t = await refreshTokens(deps.fetchFn, deps.meta, deps.cfg, current.refreshToken);
      if (t.refresh_token) {
        // Kept before anything else can go wrong: the provider may take each one only once (FND-183).
        current.refreshToken = t.refresh_token;
        await store.save(current);
      }
      const user = t.id_token ? await userFrom(t.id_token, current, deps) : current.user;
      Object.assign(current, {
        accessToken: t.access_token,
        refreshToken: t.refresh_token ?? current.refreshToken,
        idToken: t.id_token ?? current.idToken,
        accessExpiresAt: now() + (t.expires_in ?? 300) * 1000,
        user,
      });
    } catch (e) {
      // Refused, or an answer about somebody else or that nobody signed: the session ends. Anything else is a fault.
      if (!(e instanceof OidcError) || (e.code !== "refused" && e.code !== "id_token")) throw e;
      await store.delete(current.id);
      return null;
    }
    await store.save(current);
    return current.accessToken;
  } finally {
    await store.unlockRefresh(session.id);
  }
}

/**
 * The person as the provider describes them now, from the ID token that came with a refresh, so that a role taken away
 * is gone at the next refresh and not at the next sign-in (FND-41). A provider that sends no ID token with a refresh
 * leaves the roles as they were at sign-in; the API still goes by the access token.
 */
async function userFrom(idToken: string, session: OidcSession, deps: RefreshDeps): Promise<OidcSession["user"]> {
  const claims = await verifiedClaims(deps.fetchFn, deps.meta, idToken, {
    issuer: deps.meta.issuer,
    audience: deps.cfg.clientId,
    nonce: null,
    tenantId: deps.cfg.tenantId,
    ...(deps.now ? { now: Math.floor(deps.now() / 1000) } : {}),
  });
  if (claims.sub !== session.user.sub) throw new OidcError("id_token", "the refresh is for somebody else");
  return userOf(claims);
}

/** The claims of an ID token that verifies. A key may have rotated since the key set was cached: it is re-read once. */
export async function verifiedClaims(
  fetchFn: FetchFn,
  meta: ProviderMetadata,
  idToken: string,
  expect: IdTokenExpectation,
): Promise<IdTokenClaims> {
  try {
    return verifyIdToken(idToken, await signingKeys(fetchFn, meta), expect);
  } catch (e) {
    if (!(e instanceof OidcError) || e.message !== "no matching signing key") throw e;
    return verifyIdToken(idToken, await signingKeys(fetchFn, meta, true), expect);
  }
}

/** Provider metadata and keys, cached for ten minutes (keys re-read on demand). */
const CACHE_MS = 10 * 60 * 1000;
let metaCache: { issuer: string; at: number; meta: ProviderMetadata } | null = null;
let keyCache: { uri: string; at: number; keys: Jwk[] } | null = null;

export async function providerMetadata(fetchFn: FetchFn, issuer: string, now = Date.now()): Promise<ProviderMetadata> {
  if (metaCache && metaCache.issuer === issuer && now - metaCache.at < CACHE_MS) {
    return metaCache.meta;
  }
  const meta = await discover(fetchFn, issuer);
  metaCache = { issuer, at: now, meta };
  return meta;
}

/** The signing keys; `refresh` forces a re-read (a key rotated since the cache). */
export async function signingKeys(
  fetchFn: FetchFn,
  meta: ProviderMetadata,
  refresh = false,
  now = Date.now(),
): Promise<Jwk[]> {
  if (!refresh && keyCache && keyCache.uri === meta.jwks_uri && now - keyCache.at < CACHE_MS) {
    return keyCache.keys;
  }
  const keys = await fetchJwks(fetchFn, meta);
  keyCache = { uri: meta.jwks_uri, at: now, keys };
  return keys;
}

/** For tests: forget the caches. */
export function resetOidcCaches(): void {
  metaCache = null;
  keyCache = null;
}

export { OidcError };
