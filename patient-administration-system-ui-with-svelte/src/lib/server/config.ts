// Server-side BFF configuration (never bundled into the browser).

import * as env from "$app/env/private";
import { error } from "@sveltejs/kit";
import { readFileSync } from "node:fs";
import type { OidcConfig } from "./oidc";
import { knownZone } from "../views.js";

/**
 * The clinic's time zone (`PAS_TIMEZONE`, the same setting the PAS reads), or `null` when it is not set. There is
 * no default (NFR-41). Pages show appointment days and times on this clock, as the reminders do (PA-13). A name
 * the runtime does not know is an error that names it, not an unset zone.
 */
export function clinicTimeZone(): string | null {
  const name = (env.PAS_TIMEZONE ?? "").trim();
  if (!name) return null;
  const zone = knownZone(name);
  if (!zone) throw new Error(`PAS_TIMEZONE=${JSON.stringify(env.PAS_TIMEZONE)} is not a time zone name`);
  return zone;
}

/** What the error page is told when a page that shows or takes times has no zone to do it in. */
export const TIME_ZONE_REQUIRED = "time_zone_required";

/** The clinic's time zone for a page that shows or takes times: with none set, the page is refused. */
export function requireClinicTimeZone(): string {
  return clinicTimeZone() ?? error(503, { message: TIME_ZONE_REQUIRED });
}

/** PAS REST API base URL and the shared bearer token the BFF adds to every call. */
export const PAS_API_URL = (env.PAS_API_URL || "http://localhost:8080").replace(/\/$/, "");

/**
 * The credential the BFF presents to the PAS API. With `PAS_API_TOKEN_FILE` it is read from that file
 * (re-read at most every 5 seconds), because a per-user-auth deployment uses a short-lived service
 * token that a sidecar rotates; otherwise `PAS_API_TOKEN`. An unreadable file yields no credential,
 * so the API refuses the call rather than the BFF sending a stale one.
 */
let cached: { at: number; value: string } | null = null;
export function serviceToken(): string {
  const file = (env.PAS_API_TOKEN_FILE ?? "").trim();
  if (!file) return env.PAS_API_TOKEN || "";
  const now = Date.now();
  if (cached && now - cached.at < 5_000) return cached.value;
  let value: string;
  try {
    value = readFileSync(file, "utf8").trim();
  } catch {
    value = "";
  }
  cached = { at: now, value };
  return value;
}

const DEV_OIDC_SECRET = "pas_dev_client_secret";

function isLocalIssuer(issuer: string): boolean {
  try {
    const u = new URL(issuer);
    return u.hostname === "localhost" || u.hostname === "127.0.0.1" || u.hostname === "::1" || u.hostname === "[::1]";
  } catch {
    return false;
  }
}

/** Read a secret from `<NAME>_FILE` when set, failing closed without echoing secret contents. */
export function readSecretFile(filePath: string, varName: string): string {
  let raw: string;
  try {
    raw = readFileSync(filePath, "utf8");
  } catch {
    throw new Error(`${varName} could not be read`);
  }
  const value = raw.trim();
  if (!value) {
    throw new Error(`${varName} points to an empty file`);
  }
  return value;
}

/** OpenID Connect settings, or `null` when `OIDC_ISSUER` and `OIDC_CLIENT_ID` are not both set. */
export function oidcConfig(): OidcConfig | null {
  const issuer = (env.OIDC_ISSUER ?? "").trim();
  const clientId = (env.OIDC_CLIENT_ID ?? "").trim();
  if (!issuer || !clientId) return null;
  const secretFile = (env.OIDC_CLIENT_SECRET_FILE ?? "").trim();
  const clientSecret = secretFile
    ? readSecretFile(secretFile, "OIDC_CLIENT_SECRET_FILE")
    : (env.OIDC_CLIENT_SECRET ?? "").trim() || undefined;
  if (clientSecret === DEV_OIDC_SECRET && !isLocalIssuer(issuer)) {
    throw new Error("OIDC_CLIENT_SECRET must not be the shipped development secret for a non-local issuer");
  }
  return {
    issuer,
    clientId,
    clientSecret,
    scopes: (env.OIDC_SCOPES ?? "").trim() || "openid profile email",
    tenantId: (env.OIDC_TENANT_ID ?? "").trim() || undefined,
    idpHint: (env.OIDC_IDP_HINT ?? "").trim() || undefined,
  };
}

/** A length of time a setting gives, or `otherwise` when it is unset. Anything else stops the server, naming it (FND-239). */
function duration(name: string, raw: string | undefined, otherwise: number, zero: boolean): number {
  const said = (raw ?? "").trim();
  if (said === "") return otherwise;
  const n = /^\d+(\.\d+)?$/.test(said) ? Number(said) : Number.NaN;
  if (Number.isNaN(n) || (n === 0 && !zero)) throw new Error(`${name} is not a length of time: ${said}`);
  return n;
}

/** Deployment options for the OIDC flow that are not part of the protocol. */
export function oidcOptions(): {
  redirectUri?: string;
  sessionSeconds: number;
  idleSeconds: number;
  endProviderSession: boolean;
} {
  const idleMinutes = duration("OIDC_IDLE_MINUTES", env.OIDC_IDLE_MINUTES, 30, true);
  const hours = duration("OIDC_SESSION_HOURS", env.OIDC_SESSION_HOURS, 8, false);
  return {
    redirectUri: (env.OIDC_REDIRECT_URI ?? "").trim() || undefined,
    sessionSeconds: Math.round(hours * 3600),
    idleSeconds: Math.round(idleMinutes * 60),
    endProviderSession: (env.OIDC_END_SESSION ?? "").trim() === "true",
  };
}
