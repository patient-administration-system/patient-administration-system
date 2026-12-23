// Route guards. Each returns the signed-in session or redirects/refuses, so a
// page can never render for the wrong person even when the nav hides the link.

import { error, redirect } from "@sveltejs/kit";
import type { OidcSession } from "./oidc-session";
import { isAdmin, isAggregatesOnly, isStaff, patientScope } from "../access";
import { localizePath, type Locale } from "../locales";
import { identityProofed, type FetchFn } from "./pas";

type Locals = { oidc: OidcSession | null; locale: Locale; signInFault?: boolean };

function signedIn(locals: Locals, returnTo: string): OidcSession {
  // Still signed in, but nobody can say so for now: not a sign-in page, where the person would start again (FND-40).
  if (!locals.oidc && locals.signInFault) error(502, "The sign-in service is not available");
  if (!locals.oidc) {
    // The page to come back to is remembered in the reader's own language.
    redirect(
      303,
      `${localizePath("/signin", locals.locale)}?return=${encodeURIComponent(localizePath(returnTo, locals.locale))}`,
    );
  }
  return locals.oidc;
}

export function requireStaff(locals: Locals, returnTo: string): OidcSession {
  const s = signedIn(locals, returnTo);
  if (!isStaff(s.user)) error(403, "Staff access is required");
  return s;
}

/** The aggregates-only role (FR-244), and nobody else: staff have their own reports. */
export function requireAggregatesOnly(locals: Locals, returnTo: string): OidcSession {
  const s = signedIn(locals, returnTo);
  if (!isAggregatesOnly(s.user)) error(403, "This page is for the anonymous-figures role");
  return s;
}

export function requireAdmin(locals: Locals, returnTo: string): OidcSession {
  const s = signedIn(locals, returnTo);
  if (!isAdmin(s.user)) error(403, "Administrator access is required");
  return s;
}

/**
 * A patient session whose account staff have proofed as that patient (DTAC-9). The person id still comes from
 * the verified token, but the account reaches nothing until the PAS says staff recorded checking who it
 * belongs to, and that it is this patient. Anything but a clear yes is a no: a fault in the check refuses.
 */
export async function requireProofedPatient(
  locals: Locals,
  fetch: FetchFn,
  returnTo: string,
): Promise<{ session: OidcSession; personId: string }> {
  const scope = requirePatient(locals, returnTo);
  let proofed: boolean;
  try {
    proofed = await identityProofed(fetch, scope.session.user.sub, scope.personId);
  } catch {
    proofed = false;
  }
  if (!proofed) error(403, "Your account has not been checked by our staff yet. Please contact the surgery or clinic.");
  return scope;
}

/** A patient session, plus the one person id it may read. */
export function requirePatient(locals: Locals, returnTo: string): { session: OidcSession; personId: string } {
  const s = signedIn(locals, returnTo);
  const personId = patientScope(s.user);
  if (!personId) error(403, "This sign-in is not linked to a patient record");
  return { session: s, personId };
}
