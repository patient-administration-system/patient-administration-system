import type { LayoutServerLoad } from "./$types";
import { navFor } from "#lib/access.js";
import { clinicTimeZone } from "#lib/server/config.js";

export const load: LayoutServerLoad = ({ locals }) => {
  const user = locals.oidc?.user ?? null;
  return { userName: user?.name ?? null, nav: navFor(user), theme: locals.theme, timeZone: clinicTimeZone() };
};
