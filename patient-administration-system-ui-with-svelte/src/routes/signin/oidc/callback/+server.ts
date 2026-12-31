// Finish the sign-in. Every check fails closed to the sign-in page with a
// generic error (the reason is logged by code, never with a token): state must
// match the login this browser started (a cookie, deleted here), the code must
// exchange with the PKCE verifier, and the ID token must verify.
import type { RequestHandler } from "./$types";
import { error, redirect } from "@sveltejs/kit";
import { oidcConfig, oidcOptions } from "#lib/server/config.js";
import { OidcError, exchangeCode } from "#lib/server/oidc.js";
import {
  OIDC_COOKIE,
  OIDC_COOKIE_OPTIONS,
  OIDC_TX_COOKIE,
  openTransaction,
  providerMetadata,
  verifiedClaims,
} from "#lib/server/oidc-session.js";
import { sessions } from "#lib/server/session-store-instance.js";
import { DEFAULT_LOCALE, localizePath, normalizeLocale } from "#lib/locales.js";

/** The errors an authorization server may send back (RFC 6749 4.1.2.1, OpenID Connect Core 3.1.2.6). */
const PROVIDER_ERRORS = new Set([
  "access_denied",
  "account_selection_required",
  "consent_required",
  "interaction_required",
  "invalid_request",
  "invalid_request_object",
  "invalid_request_uri",
  "invalid_scope",
  "login_required",
  "registration_not_supported",
  "request_not_supported",
  "request_uri_not_supported",
  "server_error",
  "temporarily_unavailable",
  "unauthorized_client",
  "unsupported_response_type",
]);

export const GET: RequestHandler = async ({ url, cookies, fetch, locals }) => {
  const cfg = oidcConfig();
  if (!cfg) error(404, "Sign-in is not configured");
  // The callback is not locale-prefixed (the provider needs one fixed address), so the reader's
  // language comes from the login that was started in it.
  let language = locals.locale ?? DEFAULT_LOCALE;
  const signin = (error: string) => `${localizePath("/signin", language)}?error=${error}`;
  const fail = (reason: string): never => {
    console.warn(`oidc sign-in refused: ${reason}`);
    redirect(303, signin("failed"));
  };

  const state = url.searchParams.get("state") ?? "";
  const tx = openTransaction(cookies.get(OIDC_TX_COOKIE), state);
  cookies.delete(OIDC_TX_COOKIE, OIDC_COOKIE_OPTIONS);
  if (tx) language = normalizeLocale(tx.locale) ?? language;
  else fail("state");

  const denied = url.searchParams.get("error");
  if (denied) {
    // The address is the visitor's to write, so only a code we know goes in the log (FND-230).
    console.warn(`oidc sign-in refused: provider error ${PROVIDER_ERRORS.has(denied) ? denied : "unrecognised"}`);
    redirect(303, signin(denied === "access_denied" ? "denied" : "failed"));
  }
  const code = url.searchParams.get("code");
  if (!code) fail("no code");

  let session;
  try {
    const meta = await providerMetadata(fetch, cfg.issuer);
    const tokens = await exchangeCode(fetch, meta, cfg, {
      code: code as string,
      verifier: tx!.verifier,
      redirectUri: tx!.redirectUri,
    });
    if (!tokens.id_token) throw new OidcError("id_token", "no ID token");
    const expect = { issuer: meta.issuer, audience: cfg.clientId, nonce: tx!.nonce, tenantId: cfg.tenantId };
    const claims = await verifiedClaims(fetch, meta, tokens.id_token, expect);
    session = await sessions().createSession({
      accessToken: tokens.access_token,
      refreshToken: tokens.refresh_token,
      idToken: tokens.id_token,
      expiresInSeconds: tokens.expires_in,
      sessionSeconds: oidcOptions().sessionSeconds,
      claims,
    });
  } catch (e) {
    // The code and the reason ("id_token: expired") help an operator; neither holds a secret.
    fail(e instanceof OidcError ? `${e.code}: ${e.message}` : "unexpected");
  }

  const prior = cookies.get(OIDC_COOKIE);
  if (prior) await sessions().delete(prior);
  cookies.set(OIDC_COOKIE, session!.id, { ...OIDC_COOKIE_OPTIONS, maxAge: oidcOptions().sessionSeconds });
  redirect(303, tx!.returnTo);
};
