// Who the backend-for-frontend is acting for, as the PAS API sees it (DTAC-4).
//
// The BFF authenticates to the API as a trusted *service* (its own token). The API then records
// `svc:<service> for <person>` in the audit log when the request carries `X-On-Behalf-Of`. The
// header is only honoured from an authenticated service, so a browser cannot use it to impersonate
// anyone; this wrapper is the one place the BFF sets it. Pure, so it is unit-tested.

export const ON_BEHALF_OF = "x-on-behalf-of";
const MAX_LENGTH = 200;

/** A header-safe actor id, or `undefined` when there is nothing usable. */
export function sanitizeActor(actor: string | null | undefined): string | undefined {
  if (!actor) return undefined;
  // Printable ASCII only: this travels in an HTTP header and ends up in an audit log.
  const clean = actor
    .replace(/[^\x20-\x7e]/g, "")
    .trim()
    .slice(0, MAX_LENGTH);
  return clean === "" ? undefined : clean;
}

/** `fetch`, with the acting person named on every request. Unchanged when there is no actor. */
export function actingAs(fetchFn: typeof fetch, actor: string | null | undefined): typeof fetch {
  const who = sanitizeActor(actor);
  if (!who) return fetchFn;
  return (input, init) => {
    const headers = new Headers(init?.headers);
    headers.set(ON_BEHALF_OF, who);
    return fetchFn(input, { ...init, headers });
  };
}

/** The header that tells the API the person's roles, so that it can list the views shared with one of them (FND-185). */
export const ON_BEHALF_OF_ROLES = "x-on-behalf-of-roles";

/** `fetch`, also telling the API which roles the person has. The API gives nobody more for it than shared views. */
export function actingWithRoles(fetchFn: typeof fetch, roles: readonly string[]): typeof fetch {
  if (roles.length === 0) return fetchFn;
  const said = new URLSearchParams(roles.map((role) => ["role", role])).toString();
  return (input, init) => {
    const headers = new Headers(init?.headers);
    headers.set(ON_BEHALF_OF_ROLES, said);
    return fetchFn(input, { ...init, headers });
  };
}

/** The header that names the role of the person the BFF acts for, when that role limits what the API may give. */
export const ON_BEHALF_OF_ROLE = "x-on-behalf-of-role";

/**
 * `fetch`, also telling the API that the person is held to `role` (FR-244). The API applies that role's limit to
 * the BFF's own service token, so a bug in a page cannot widen what the person sees. It can only narrow.
 */
export function actingInRole(fetchFn: typeof fetch, role: string): typeof fetch {
  return (input, init) => {
    const headers = new Headers(init?.headers);
    headers.set(ON_BEHALF_OF_ROLE, role);
    return fetchFn(input, { ...init, headers });
  };
}
