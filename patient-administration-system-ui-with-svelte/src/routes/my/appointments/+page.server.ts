import type { PageServerLoad } from "./$types";
import { requireProofedPatient } from "#lib/server/guard.js";
import { patientAppointments } from "#lib/server/pas.js";
import { fromPas, pageFromPas, signedInFetch } from "#lib/server/route.js";
import { requireClinicTimeZone } from "#lib/server/config.js";
import { todayIn } from "#lib/views.js";

// A patient sees only their own appointments: the person id comes from the
// verified ID token, never from the URL or the browser. The visits to come are read on their own and the
// history a page at a time (`?older=` carries the next page's cursor), so a long record stays bounded (PA-14).
export const load: PageServerLoad = async ({ locals, fetch, url }) => {
  const { personId } = await requireProofedPatient(locals, fetch, "/my/appointments");
  const zone = requireClinicTimeZone();
  const f = signedInFetch(fetch, locals);
  const [upcoming, past] = await Promise.all([
    fromPas(patientAppointments(f, personId, "upcoming"), { notFound: true }),
    // A link from before a restart starts the list again, as on the staff pages (FND-53).
    pageFromPas(url, (older) => patientAppointments(f, personId, "past", older), { notFound: true, param: "older" }),
  ]);
  return {
    upcoming: upcoming.rows,
    past: past.rows,
    olderHref: past.nextHref,
    today: todayIn(zone, Date.now()),
    timeZone: zone,
  };
};
