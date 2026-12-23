// The words for the codes the PAS keeps (FND-56): statuses, history entries and report groups. Staff read their own
// language, not `no_show`. The codes are lists in the code of the PAS (`string_enum!` in the domain crate, the SQL of
// `src/history/mod.rs` and `src/analytics/dims.rs`); one these tables do not know is still shown, after the words
// "Another change", so that nothing is hidden.
import { hasMessage } from "./i18n.svelte.js";
import type { Translate } from "./views.js";

/** The words for `code` at `key`; for a code with no words yet, words that say so and the code. */
function said(t: Translate, key: string | undefined, code: string): string {
  return key && hasMessage(key) ? t(key) : `${t("history.other")} (${code})`;
}

export const referralLabel = (t: Translate, s: string) =>
  said(t, s === "booked" ? "status.booked" : `referral.${s}`, s);
export const waitlistLabel = (t: Translate, s: string) => said(t, `waitlist.column.${s}`, s);
export const pathwayLabel = (t: Translate, s: string) => said(t, `pathway.${s}`, s);
export const letterLabel = (t: Translate, s: string) => said(t, `letter.${s}`, s);
export const stopLabel = (t: Translate, s: string) => said(t, `stop.${s}`, s);

/** What the audit log says was done to an appointment, and the words for it. */
const ACTIONS: Record<string, string> = {
  book: "status.booked",
  book_via_hl7v2_s12: "status.booked",
  cancel: "status.cancelled",
  check_in: "status.arrived",
  complete: "status.fulfilled",
  no_show: "status.no_show",
  reschedule_via_hl7v2_s13: "history.rescheduled",
  rebook_offer_chosen: "history.rescheduled",
  modify_via_hl7v2_s14: "history.changed",
  modality_kept_on_move: "history.changed",
  moved: "history.room",
  reply_confirm: "history.confirmed",
  reply_cancel: "history.cancelled",
  reply_cancel_held: "history.cancel_held",
  reply_rebook: "history.rebook_asked",
  reply_convert: "history.convert_asked",
  conversion_confirmed: "history.converted",
  conversion_vetoed: "history.convert_refused",
  video_fell_back_to_phone: "history.to_phone",
  transport_booked: "history.ride_booked",
  transport_cancelled: "history.ride_cancelled",
  transport_not_booked: "history.ride_missing",
  follow_up_task_created: "history.follow_up_opened",
  follow_up_task_closed: "history.follow_up_closed",
  staff_call_completed: "history.called",
  record_barrier: "history.reason",
};

/** Why something happened: a reason code, what became of a reply or a text, or what a message was sent for. */
const REASONS: Record<string, string> = {
  applied: "outcome.done",
  stop: "outcome.done",
  start: "outcome.done",
  help: "outcome.done",
  stop_kind: "outcome.done",
  start_kind: "outcome.done",
  rejected: "outcome.refused",
  asked: "outcome.asked",
  needs_staff: "outcome.staff",
  held_for_staff: "outcome.staff",
  call_task: "outcome.staff",
  unmatched: "outcome.unmatched",
  ambiguous_number: "outcome.unmatched",
  no_open_reminder: "outcome.unmatched",
  unknown_appointment: "outcome.unmatched",
  unknown: "text.unknown",
  sent: "letter.sent",
  failed: "letter.failed",
  skipped_replied: "step.replied",
  skipped_late: "step.late",
  skipped_no_channel: "step.no_channel",
  skipped_opted_out: "step.opted_out",
  skipped_not_booked: "step.not_booked",
  capped: "step.capped",
  manual: "why.manual",
  reminder: "why.reminder",
  "reminder_ladder:main": "step.main",
  "reminder_ladder:second": "step.second",
  "reminder_ladder:final": "step.final",
  slot_offer: "why.slot_offer",
  patient_cancelled: "history.cancelled",
  patient_cancel: "history.cancelled",
  patient_request: "history.cancelled",
  patient_cancel_held: "history.cancel_held",
  patient_confirm: "history.confirmed",
  patient_rebook: "history.rebook_asked",
  provider_cancelled: "why.provider",
  provider_request: "why.provider",
  system_cancelled: "why.system",
  rescheduled: "history.rescheduled",
  no_show: "status.no_show",
  moved_room: "history.room",
  cannot_travel: "link.why.cannot_travel",
  cost: "link.why.cost",
  caring: "link.why.caring",
  work: "link.why.work",
  unwell: "link.why.unwell",
  anxiety: "link.why.anxiety",
  access_need: "link.why.access_need",
  other: "link.why.other",
  feel_better: "why.feel_better",
  forgot: "why.forgot",
  no_longer_needed: "why.no_longer_needed",
  could_not_cancel: "why.could_not_cancel",
  already_started: "why.started",
  slot_unavailable: "why.taken",
};

/** Refusals that say the appointment's state in the code: `not_cancellable:cancelled`. */
const NOT_POSSIBLE =
  /^(not_(movable|confirmable|cancellable|convertible|virtual_ok)|already_converted|person_mismatch)(:|$)/;

export interface HistoryCodes {
  kind: string | null;
  action: string | null;
  reason_code: string | null;
}

/** The code after `prefix`, as the history's SQL builds it: `message_sent` is `sent`. */
const after = (prefix: string, action: string) => (action.startsWith(prefix) ? action.slice(prefix.length) : action);

/** What happened, in words: "Message: Sent", "Text from the patient: wants to cancel", "The patient confirmed". */
export function historyWhat(t: Translate, r: HistoryCodes): string {
  const action = r.action ?? "";
  switch (r.kind) {
    case "message":
      return t("history.message", { status: letterLabel(t, after("message_", action)) });
    case "text":
      return t("history.text", { what: said(t, `text.${r.reason_code ?? "unknown"}`, r.reason_code ?? "") });
    case "reminder_step":
      return said(t, `step.${after("reminder_step_", action)}`, action);
    case "reply": {
      // `reply_confirm_applied`: what the patient asked for, then what became of it.
      const [, asked, became] = /^(reply_[a-z]+)_(applied|rejected)$/.exec(action) ?? [];
      return asked && became
        ? `${said(t, ACTIONS[asked], asked)} (${said(t, REASONS[became], became)})`
        : said(t, ACTIONS[action], action);
    }
    default:
      return said(t, ACTIONS[action], action);
  }
}

/** Why, in words, or nothing. For a text it is what became of it, since what it asked for is in {@link historyWhat}. */
export function historyWhy(t: Translate, r: HistoryCodes): string {
  const code = r.kind === "text" ? after("text_", r.action ?? "") : r.reason_code;
  if (!code) return "";
  return said(t, NOT_POSSIBLE.test(code) ? "why.not_possible" : REASONS[code], code);
}

/**
 * The words for one group of a report. A specialty is a name the service chose, an age band and a quintile are numbers,
 * and a language is named by the browser's own list, in the reader's language.
 */
export function groupLabel(t: Translate, locale: string, dim: string, value: string): string {
  if (value === "unknown") return t("insp.value.unknown");
  if (dim === "outcome") return said(t, `status.${value}`, value);
  if (dim === "language") {
    try {
      return new Intl.DisplayNames([locale], { type: "language" }).of(value) ?? value;
    } catch {
      return value;
    }
  }
  if (["time_of_day", "notice", "notice_band", "release_class"].includes(dim)) {
    return said(t, `insp.value.${value}`, value);
  }
  return value;
}
