import type { Actions, PageServerLoad } from "./$types";
import { fail } from "@sveltejs/kit";
import { requireAdmin } from "#lib/server/guard.js";
import {
  letterTemplates,
  messagingPause,
  pauseMessaging,
  resumeMessaging,
  updateLetterTemplate,
  type LetterTemplate,
  type MessagingPause,
} from "#lib/server/pas.js";
import { requireClinicTimeZone } from "#lib/server/config.js";
import { fromPas, pasFailure, signedInFetch } from "#lib/server/route.js";
import { cleanChannels } from "#lib/channels.js";
import { isUuid } from "#lib/access.js";

export const load: PageServerLoad = async ({ locals, fetch }) => {
  requireAdmin(locals, "/admin/reminders");
  const f = signedInFetch(fetch, locals);
  // FR-248: the pause is shown first. If it cannot be read the page says so and still shows the templates,
  // rather than pretending messages are going out.
  const [templates, pause] = await Promise.all([
    fromPas(letterTemplates(f)),
    messagingPause(f).catch((): MessagingPause | null => null),
  ]);
  return { templates, pause, timeZone: requireClinicTimeZone() };
};

/** The most the API takes as a reason for pausing (FR-248). */
const MAX_REASON = 500;

export const actions: Actions = {
  pause: async ({ request, locals, fetch }) => {
    requireAdmin(locals, "/admin/reminders");
    const reason = String((await request.formData()).get("reason") ?? "").trim();
    if (!reason || [...reason].length > MAX_REASON)
      return fail(400, { pauseForm: true, reason, messageKey: "admin.pause.errorReason" });
    const failed = await pasFailure(() => pauseMessaging(signedInFetch(fetch, locals), reason), {
      pauseForm: true,
      reason,
      messageKey: "admin.error.rejected",
    });
    return failed ?? { pauseForm: true, paused: true };
  },
  resume: async ({ locals, fetch }) => {
    requireAdmin(locals, "/admin/reminders");
    const failed = await pasFailure(() => resumeMessaging(signedInFetch(fetch, locals)), {
      pauseForm: true,
      messageKey: "admin.error.rejected",
    });
    return failed ?? { pauseForm: true, resumed: true };
  },
  save: async ({ request, locals, fetch }) => {
    requireAdmin(locals, "/admin/reminders");
    const form = await request.formData();
    const id = String(form.get("id") ?? "");
    if (!isUuid(id)) return fail(400, { id, messageKey: "admin.error.unknownTemplate" });
    const subject = String(form.get("subject") ?? "").trim();
    const body = String(form.get("body_tera") ?? "").trim();
    if (!subject || !body) return fail(400, { id, messageKey: "admin.error.required" });
    const channels = cleanChannels(form.getAll("channels").map(String));
    if (channels.length === 0) return fail(400, { id, messageKey: "admin.error.channelRequired" });

    // Edit only the editable fields of the template as stored, never a browser-supplied copy of the rest. A PAS
    // failure while reading it is the form's error too, not a broken page.
    const f = signedInFetch(fetch, locals);
    let current: LetterTemplate | undefined;
    const unread = await pasFailure(
      async () => {
        current = (await letterTemplates(f)).find((t) => t.id === id);
      },
      { id, messageKey: "admin.error.rejected" },
    );
    if (unread) return unread;
    if (!current) return fail(404, { id, messageKey: "admin.error.notFound" });
    const template = current;
    const seenVersion = String(form.get("updated_at") ?? "").trim() || template.updated_at;
    const failed = await pasFailure(
      () =>
        updateLetterTemplate(
          f,
          {
            ...template,
            subject,
            body_tera: body,
            channels,
            active: form.get("active") === "on",
          },
          seenVersion,
        ),
      { id, messageKey: "admin.error.rejected" },
    );
    return failed ?? { id, saved: true };
  },
};
