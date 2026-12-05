import type { PageServerLoad } from "./$types";
import { clinicTimeZone } from "#lib/server/config.js";
import { requireStaff } from "#lib/server/guard.js";
import { appointmentsBetween } from "#lib/server/pas.js";
import { fromPas, signedInFetch } from "#lib/server/route.js";
import { scheduleWindow } from "#lib/views.js";

export const load: PageServerLoad = async ({ locals, fetch }) => {
  requireStaff(locals, "/schedule");
  const { today, from, to } = scheduleWindow(clinicTimeZone(), Date.now());
  return {
    today,
    appointments: await fromPas(appointmentsBetween(signedInFetch(fetch, locals), from, to)),
  };
};
