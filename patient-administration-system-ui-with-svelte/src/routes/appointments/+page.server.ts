import type { PageServerLoad } from "./$types";
import { requireStaff } from "#lib/server/guard.js";
import {
  adjustmentsFor,
  appointmentsBetween,
  noshowFor,
  type AppointmentAdjustments,
  type NoShowItem,
} from "#lib/server/pas.js";
import { fromPas, signedInFetch } from "#lib/server/route.js";
import { requireClinicTimeZone } from "#lib/server/config.js";
import { todayIn } from "#lib/views.js";

const DAY = 86_400_000;

export const load: PageServerLoad = async ({ locals, fetch }) => {
  requireStaff(locals, "/appointments");
  const zone = requireClinicTimeZone();
  const now = Date.now();
  const f = signedInFetch(fetch, locals);
  const appointments = await fromPas(
    appointmentsBetween(f, new Date(now - 31 * DAY).toISOString(), new Date(now + 62 * DAY).toISOString()),
  );
  const noshow: NoShowItem[] = [];
  const adjustments: AppointmentAdjustments[] = [];
  let incompleteSupport = false;
  const ids = appointments.filter((a) => a.status === "booked" && Date.parse(a.start_datetime) > now).map((a) => a.id);
  // At most two requests at a time. Keep every successful batch.
  for (let i = 0; i < ids.length; i += 500) {
    const batch = ids.slice(i, i + 500);
    const [scores, needs] = await Promise.allSettled([noshowFor(f, batch), adjustmentsFor(f, batch)]);
    if (scores.status === "fulfilled") noshow.push(...scores.value.items);
    else incompleteSupport = true;
    if (needs.status === "fulfilled") adjustments.push(...needs.value);
    else incompleteSupport = true;
  }
  return { appointments, noshow, adjustments, incompleteSupport, today: todayIn(zone, now), timeZone: zone };
};
