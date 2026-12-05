import type { PageServerLoad } from "./$types";
import { requireStaff } from "#lib/server/guard.js";
import { appointmentsBetween } from "#lib/server/pas.js";
import { fromPas, signedInFetch } from "#lib/server/route.js";
import { requireClinicTimeZone } from "#lib/server/config.js";
import { scheduleWindow } from "#lib/views.js";

export const load: PageServerLoad = async ({ locals, fetch }) => {
  requireStaff(locals, "/schedule");
  const zone = requireClinicTimeZone();
  const { today, from, to } = scheduleWindow(zone, Date.now());
  return {
    today,
    timeZone: zone,
    appointments: await fromPas(appointmentsBetween(signedInFetch(fetch, locals), from, to)),
  };
};
