import type { PageServerLoad } from "./$types";
import { requireProofedPatient } from "#lib/server/guard.js";
import { portalMessages } from "#lib/server/pas.js";
import { requireClinicTimeZone } from "#lib/server/config.js";
import { pageFromPas, signedInFetch } from "#lib/server/route.js";

// Portal messages are the secure channel: SMS and email only say "you have a message"
// and link here, so the detail is shown only after sign-in, and only to its owner. One page at a time,
// newest first; `?older=` carries the cursor to the next (PA-14).
export const load: PageServerLoad = async ({ locals, fetch, url }) => {
  const { personId } = await requireProofedPatient(locals, fetch, "/my/messages");
  const f = signedInFetch(fetch, locals);
  // A link from before a restart starts the list again, as on the staff pages (FND-53).
  const page = await pageFromPas(url, (older) => portalMessages(f, personId, older), {
    notFound: true,
    param: "older",
  });
  return { timeZone: requireClinicTimeZone(), messages: page.rows, olderHref: page.nextHref };
};
