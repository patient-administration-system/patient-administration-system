//! The reminder ladder's rules (CAP-13): its steps and when each is due, the channels each tries, and what can
//! come of one. The server's \`communication::ladder\` runs it.

use super::reminders::{REMINDER_TEMPLATE_NAME, prefer_first};
use crate::models::communication::DeliveryChannel;
use crate::{Error, Result};
use jiff::{SignedDuration, Timestamp};

pub const DEFAULT_STEPS: &str = "main=7d,second=4d,call=3d,final=24h";
pub const DEFAULT_MAX_TOUCHES: usize = 4;

crate::string_enum! {
    /// One step of the reminder ladder, as `reminder_steps.step` stores it (QUAL-28).
    pub enum Step {
        Main = "main",
        Second = "second",
        Call = "call",
        Final = "final",
    }
}

impl Step {
    fn parse(s: &str) -> Option<Step> {
        s.parse().ok()
    }
    /// The message sent at this step (the call step sends none: a person phones).
    pub fn template_name(self) -> Option<&'static str> {
        match self {
            Step::Main => Some(REMINDER_TEMPLATE_NAME),
            Step::Second => Some("appointment_reminder_second"),
            Step::Final => Some("appointment_reminder_final"),
            Step::Call => None,
        }
    }
}

crate::string_enum! {
    /// What came of one step of the ladder, as `reminder_steps.outcome` stores it (QUAL-28).
    pub enum StepOutcome {
        Sent = "sent",
        Failed = "failed",
        SkippedReplied = "skipped_replied",
        SkippedLate = "skipped_late",
        SkippedNoChannel = "skipped_no_channel",
        SkippedOptedOut = "skipped_opted_out",
        Capped = "capped",
        CallTask = "call_task",
        /// Cancelled, moved or attended between the scan and the step (TSC-2).
        SkippedNotBooked = "skipped_not_booked",
    }
}

crate::string_enum! {
    /// What came of a staff phone call, as `staff_call_tasks.call_outcome` stores it.
    pub enum CallOutcome {
        Reached = "reached",
        NoAnswer = "no_answer",
        DeclinedHelp = "declined_help",
        WrongNumber = "wrong_number",
    }
}

crate::string_enum! {
    /// Why a staff call task was opened, as `staff_call_tasks.reason` stores it (QUAL-28).
    pub enum CallReason {
        Silent = "silent",
        RescheduleRequest = "reschedule_request",
        UrgentPathway = "urgent_pathway",
        TransportFailed = "transport_failed",
        HighRisk = "high_risk",
        VideoFailed = "video_failed",
        TransportUnconfirmed = "transport_unconfirmed",
        /// A phone or video visit was moved to a clinic that only sees people in person (FND-89).
        InPersonAgain = "in_person_again",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepSpec {
    pub step: Step,
    /// How long before the appointment this step is due.
    pub before: SignedDuration,
}

/// The built-in ladder (`DEFAULT_STEPS`: `main=7d,second=4d,call=3d,final=24h`), constructed directly
/// without a fallible parse.
pub fn default_steps() -> Vec<StepSpec> {
    vec![
        StepSpec {
            step: Step::Main,
            before: SignedDuration::from_hours(168),
        },
        StepSpec {
            step: Step::Second,
            before: SignedDuration::from_hours(96),
        },
        StepSpec {
            step: Step::Call,
            before: SignedDuration::from_hours(72),
        },
        StepSpec {
            step: Step::Final,
            before: SignedDuration::from_hours(24),
        },
    ]
}

/// Parse `main=7d,second=4d,call=3d,final=24h`. Units are `d` and `h`; `main` is required; steps run in
/// the order of decreasing lead time, so the list must already be in that order.
pub fn parse_steps(spec: &str) -> Result<Vec<StepSpec>> {
    let bad = |m: String| Error::validation(format!("PAS_REMINDER_STEPS: {m}"));
    let mut out: Vec<StepSpec> = Vec::new();
    for item in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, dur) = item
            .split_once('=')
            .ok_or_else(|| bad(format!("{item:?} is not step=duration")))?;
        let step = Step::parse(name.trim())
            .ok_or_else(|| bad(format!("unknown step {name:?} (main, second, call, final)")))?;
        let dur = dur.trim();
        // The last character is the unit; an empty value has none and fails to parse just below.
        let (num, unit) = dur
            .char_indices()
            .next_back()
            .and_then(|(i, _)| dur.split_at_checked(i))
            .unwrap_or(("", ""));
        let n: i64 = num
            .parse()
            .map_err(|_| bad(format!("{dur:?} is not like 7d or 24h")))?;
        // `SignedDuration::from_hours` panics when the hours do not fit; a count too large is an error.
        let before = match unit {
            "d" => crate::time::try_days(n)?,
            "h" => n
                .checked_mul(3_600)
                .map(SignedDuration::from_secs)
                .ok_or_else(|| bad(format!("{dur:?} is too long; the most is 60 days")))?,
            _ => return Err(bad(format!("{dur:?} must end in d or h"))),
        };
        if before <= SignedDuration::ZERO || before > crate::time::days(60) {
            return Err(bad(format!("{dur:?} must be between 1 hour and 60 days")));
        }
        if out.iter().any(|s| s.step == step) {
            return Err(bad(format!("{name} is listed twice")));
        }
        if let Some(prev) = out.last()
            && before >= prev.before
        {
            return Err(bad(
                "steps must be listed from the longest lead time to the shortest".into(),
            ));
        }
        out.push(StepSpec { step, before });
    }
    if !out.iter().any(|s| s.step == Step::Main) {
        return Err(bad("main is required".into()));
    }
    Ok(out)
}

/// Steps whose time has come for an appointment starting at `start`, in time order.
pub fn due_steps(steps: &[StepSpec], start: Timestamp, now: Timestamp) -> Vec<(Step, Timestamp)> {
    // A step whose time falls outside the calendar is not due: it cannot be placed.
    let mut v: Vec<(Step, Timestamp)> = steps
        .iter()
        .filter_map(|s| {
            crate::time::minus(start, s.before)
                .ok()
                .map(|at| (s.step, at))
        })
        .filter(|(_, at)| *at <= now)
        .collect();
    v.sort_by_key(|(_, at)| *at);
    v
}

/// The channels to try, in order. The first message uses the patient's preferred channel; the second
/// touch tries *other* channels first, text before the rest, and falls back to the first channel only if
/// nothing else can reach them.
pub fn channel_order(
    offered: &[DeliveryChannel],
    preferred: Option<DeliveryChannel>,
    step: Step,
    first_channel: Option<DeliveryChannel>,
) -> Vec<DeliveryChannel> {
    let base = prefer_first(offered, preferred);
    if step != Step::Second {
        return base;
    }
    let Some(used) = first_channel else {
        return base;
    };
    let mut others: Vec<DeliveryChannel> = base.iter().copied().filter(|c| *c != used).collect();
    // Text first: it is read soonest.
    others.sort_by_key(|c| {
        if *c == DeliveryChannel::Sms {
            0_i32
        } else {
            1_i32
        }
    });
    if base.contains(&used) {
        others.push(used);
    }
    others
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeliveryChannel::*;

    fn start() -> Timestamp {
        crate::time::utc(2026, 11, 20, 10, 0, 0)
    }

    #[test]
    fn test_the_default_ladder_is_seven_four_three_days_and_twenty_four_hours() {
        let s = parse_steps(DEFAULT_STEPS).unwrap();
        assert_eq!(
            s.iter().map(|x| (x.step, x.before)).collect::<Vec<_>>(),
            vec![
                (Step::Main, crate::time::days(7)),
                (Step::Second, crate::time::days(4)),
                (Step::Call, crate::time::days(3)),
                (Step::Final, SignedDuration::from_hours(24))
            ]
        );
    }

    #[test]
    fn the_built_in_ladder_is_the_one_its_text_says() {
        assert_eq!(default_steps(), parse_steps(DEFAULT_STEPS).unwrap());
        // The longest a step may be before the appointment.
        assert_eq!(
            parse_steps("main=60d").unwrap()[0].before,
            crate::time::days(60)
        );
    }

    #[test]
    fn test_bad_step_lists_are_refused() {
        for bad in [
            "",
            "second=4d",
            "main=7d,main=6d",
            "main=4d,second=7d",
            "main=7",
            "main=7w",
            "main=0d",
            "main=61d",
            "wibble=7d",
            "main",
            "main=7d,second=7d",
            // Counts too large for a duration are refused, not a panic inside the duration type.
            "main=9223372036854775807h",
            "main=9223372036854775807d",
            "main=2562047788015216h",
            "main=-1d",
        ] {
            assert!(parse_steps(bad).is_err(), "{bad:?}");
        }
        assert!(parse_steps("main=7d").is_ok());
        assert!(parse_steps(" main = 10d , final = 2d ").is_ok());
    }

    #[test]
    fn test_steps_become_due_at_their_time_and_not_before() {
        let s = parse_steps(DEFAULT_STEPS).unwrap();
        let at = |d: i32, h: i64| start() - crate::time::days(d) - SignedDuration::from_hours(h);
        assert!(due_steps(&s, start(), at(8, 0)).is_empty());
        assert_eq!(
            due_steps(&s, start(), at(7, 0))
                .iter()
                .map(|x| x.0)
                .collect::<Vec<_>>(),
            vec![Step::Main]
        );
        assert_eq!(
            due_steps(&s, start(), at(4, 0))
                .iter()
                .map(|x| x.0)
                .collect::<Vec<_>>(),
            vec![Step::Main, Step::Second]
        );
        assert_eq!(
            due_steps(&s, start(), at(0, 2)).len(),
            4,
            "a late-booked appointment has them all due; only the latest runs"
        );
        assert_eq!(
            due_steps(&s, start(), at(0, 2)).last().unwrap().0,
            Step::Final
        );
    }

    #[test]
    fn test_the_second_touch_tries_other_channels_with_text_first_and_the_first_channel_last() {
        let offered = [WhatsApp, AppleMessages, Sms, Email];
        // The first message went by WhatsApp: the second tries SMS, then the rest, WhatsApp last.
        assert_eq!(
            channel_order(&offered, Some(WhatsApp), Step::Second, Some(WhatsApp)),
            vec![Sms, AppleMessages, Email, WhatsApp]
        );
        // The main message follows the patient's preference.
        assert_eq!(
            channel_order(&offered, Some(Email), Step::Main, None),
            vec![Email, WhatsApp, AppleMessages, Sms]
        );
        // The final nudge does too.
        assert_eq!(
            channel_order(&offered, Some(Sms), Step::Final, Some(WhatsApp)),
            vec![Sms, WhatsApp, AppleMessages, Email]
        );
        // If the first message never went, the second is just the preference order.
        assert_eq!(
            channel_order(&offered, Some(Sms), Step::Second, None),
            vec![Sms, WhatsApp, AppleMessages, Email]
        );
        // A patient reachable only on the channel already used still gets the second touch there.
        assert_eq!(
            channel_order(&[Sms], None, Step::Second, Some(Sms)),
            vec![Sms]
        );
    }

    #[test]
    fn test_each_sending_step_has_a_template_and_the_call_step_has_none() {
        assert_eq!(Step::Main.template_name(), Some("appointment_reminder"));
        assert!(Step::Second.template_name().is_some() && Step::Final.template_name().is_some());
        assert_eq!(Step::Call.template_name(), None);
    }
}
