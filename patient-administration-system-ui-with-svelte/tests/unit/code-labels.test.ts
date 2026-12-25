// @vitest-environment node
// FND-56: every code the PAS can put on a staff page has words in every language. The lists are the CHECK constraints of
// the database, the `string_enum!` lists of the domain crate, and the actions the PAS writes to an appointment's audit log.
import { describe, expect, it } from "vitest";
import { ensureAllLocales, translate } from "#lib/i18n.svelte.js";
import { LOCALES, type Locale } from "#lib/locales.js";
import {
  groupLabel,
  historyWhat,
  historyWhy,
  letterLabel,
  pathwayLabel,
  referralLabel,
  stopLabel,
  waitlistLabel,
} from "#lib/code-labels.js";

await ensureAllLocales();
const inLocale = (l: Locale) => (key: string, values?: Record<string, string | number>) => translate(key, l, values);
const en = inLocale("en-001");
const list = (s: string) => s.trim().split(/\s+/);
const history = (kind: string, action: string, reason_code: string | null = null) => ({ kind, action, reason_code });

const ACTIONS =
  list(`book book_via_hl7v2_s12 cancel check_in complete no_show reschedule_via_hl7v2_s13 rebook_offer_chosen
  modify_via_hl7v2_s14 modality_kept_on_move moved reply_confirm reply_cancel reply_cancel_held reply_rebook reply_convert
  conversion_confirmed conversion_vetoed video_fell_back_to_phone transport_booked transport_cancelled transport_not_booked
  follow_up_task_created follow_up_task_closed staff_call_completed record_barrier`);
const REASONS =
  list(`patient_cancelled patient_cancel patient_cancel_held patient_confirm patient_rebook provider_cancelled
  system_cancelled rescheduled no_show moved_room cannot_travel caring work feel_better unwell forgot other anxiety cost
  no_longer_needed could_not_cancel access_need`);
const REPLY_REFUSALS =
  list(`held_for_staff not_movable not_confirmable:cancelled not_virtual_ok person_mismatch slot_unavailable
  not_convertible:proposed already_started already_converted not_cancellable:cancelled unknown_appointment`);
const TEXT_OUTCOMES = list(`applied rejected asked needs_staff stop start help unknown unmatched ambiguous_number
  no_open_reminder stop_kind start_kind`);
const INTENTS = list("confirm cancel reschedule stop start help choice unknown stop_surveys start_surveys");
const STEP_OUTCOMES =
  list(`sent failed skipped_replied skipped_late skipped_no_channel skipped_opted_out capped call_task
  skipped_not_booked`);
const TRIGGERS = list("manual reminder reminder_ladder:main reminder_ladder:second reminder_ladder:final slot_offer");
const LETTERS = list("pending sent failed");

/** Everything the pages can show, in the language of `t`. */
function everything(t: typeof en, locale: string): string[] {
  const out: string[] = [];
  for (const a of ACTIONS) out.push(historyWhat(t, history("audit", a)));
  for (const r of REASONS) out.push(historyWhy(t, history("audit", "cancel", r)));
  for (const r of REPLY_REFUSALS) out.push(historyWhy(t, history("reply", "reply_cancel_rejected", r)));
  for (const a of ["confirm", "cancel", "rebook", "convert"])
    for (const s of ["applied", "rejected"]) out.push(historyWhat(t, history("reply", `reply_${a}_${s}`)));
  for (const o of TEXT_OUTCOMES) out.push(historyWhy(t, history("text", `text_${o}`, "confirm")));
  for (const i of INTENTS) out.push(historyWhat(t, history("text", "text_applied", i)));
  for (const s of ["main", "second", "call", "final"])
    out.push(historyWhat(t, history("reminder_step", `reminder_step_${s}`)));
  for (const o of STEP_OUTCOMES) out.push(historyWhy(t, history("reminder_step", "reminder_step_main", o)));
  for (const s of LETTERS) out.push(historyWhat(t, history("message", `message_${s}`)), letterLabel(t, s));
  for (const r of TRIGGERS) out.push(historyWhy(t, history("message", "message_sent", r)));
  for (const s of list("received waitlisted booked closed returned_with_advice redirected"))
    out.push(referralLabel(t, s));
  for (const s of list("waiting booked removed treated")) out.push(waitlistLabel(t, s));
  for (const s of list("active paused stopped")) out.push(pathwayLabel(t, s));
  for (const s of list("treatment_started downgraded died withdrawn entered_in_error")) out.push(stopLabel(t, s));
  const groups: [string, string][] = [
    ["outcome", "proposed booked arrived fulfilled cancelled no_show"],
    ["time_of_day", "morning afternoon evening"],
    ["notice", "early_release late_release silent_miss not_released"],
    ["notice_band", "silent_miss 0_days 1_2_days 3_6_days 7_plus_days"],
    ["release_class", "early_release late_release silent_miss"],
    ["specialty", "unknown"],
  ];
  for (const [dim, values] of groups) for (const v of list(values)) out.push(groupLabel(t, locale, dim, v));
  return out;
}

describe("the words for the PAS's codes", () => {
  it("say what happened and why", () => {
    expect(historyWhat(en, history("message", "message_sent", "reminder_ladder:second"))).toMatch(/^Message: .?Sent/);
    expect(historyWhy(en, history("message", "message_sent", "reminder_ladder:second"))).toBe("Second reminder");
    expect(historyWhat(en, history("reply", "reply_cancel_rejected", "held_for_staff"))).toBe(
      "The patient cancelled (Refused)",
    );
    expect(historyWhy(en, history("text", "text_needs_staff", "reschedule"))).toBe("Passed to staff");
    expect(historyWhy(en, history("audit", "book"))).toBe("");
    expect(groupLabel(en, "en", "language", "unknown_language")).toBe("unknown_language");
    expect(groupLabel(en, "cy", "language", "cy")).toBe("Cymraeg");
    expect(groupLabel(en, "en", "specialty", "eye_clinic"), "a name the service chose").toBe("eye_clinic");
  });

  it("show a code that has no words yet, and say that it is one", () => {
    expect(historyWhat(en, history("audit", "brand_new"))).toBe("Another change (brand_new)");
  });

  for (const locale of LOCALES) {
    it(`are there for every code in ${locale}`, () => {
      const shown = everything(inLocale(locale), locale);
      expect(shown.filter((s) => /[a-z0-9]_[a-z0-9]/.test(s) || s.trim() === "")).toEqual([]);
    });
  }
});
