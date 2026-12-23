//! rtt — Referral-to-Treatment pathway and clock arithmetic.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

crate::string_enum! {
    pub enum RTTStatus {
        Active = "active",
        Paused = "paused",
        Stopped = "stopped",
    }
}

impl RTTStatus {
    /// The clock moves allowed (OFH-12): an active clock may pause or stop, a paused one may resume or stop,
    /// and a stopped one stays stopped. Anything else (pausing a paused clock, resuming an active or stopped
    /// one, stopping twice) would put a wrong waiting time on the record.
    ///
    /// ```
    /// use patient_administration_system_domain::models::rtt::RTTStatus::{Active, Paused, Stopped};
    /// assert!(Active.may_become(Paused) && Active.may_become(Stopped));
    /// assert!(Paused.may_become(Active) && Paused.may_become(Stopped));
    /// assert!(!Stopped.may_become(Active) && !Paused.may_become(Paused) && !Active.may_become(Active));
    /// ```
    pub fn may_become(self, next: RTTStatus) -> bool {
        use RTTStatus::{Active, Paused, Stopped};
        matches!(
            (self, next),
            (Active, Paused | Stopped) | (Paused, Active | Stopped)
        )
    }

    /// Why a move is refused, in the words the caller sees.
    pub fn refusal(self, next: RTTStatus) -> &'static str {
        use RTTStatus::{Active, Paused, Stopped};
        match (self, next) {
            (Stopped, _) => {
                "that RTT clock has stopped; a stopped clock cannot be paused, resumed or stopped again"
            }
            (Paused, Paused) => "that RTT clock is already paused",
            (Active, Active) => "that RTT clock is running, so it cannot be resumed",
            _ => "that move of the RTT clock is not allowed",
        }
    }
}

crate::string_enum! {
    pub enum RTTEventKind {
        Started = "started",
        Paused = "paused",
        Resumed = "resumed",
        Stopped = "stopped",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RTTPathway {
    pub id: Uuid,
    pub person_id: Uuid,
    pub target_service: String,
    pub breach_weeks: u32,
    pub status: RTTStatus,
    pub started_at: Timestamp,
    pub stopped_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl RTTPathway {
    /// A pathway whose clock starts now. `breach_weeks` is the caller's: the target differs by country and is a
    /// setting (`PAS_RTT_BREACH_WEEKS`), kept on the pathway so that a later change does not move it (FR-255).
    pub fn new(person_id: Uuid, target_service: impl Into<String>, breach_weeks: u32) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            person_id,
            target_service: target_service.into(),
            breach_weeks,
            status: RTTStatus::Active,
            started_at: now,
            stopped_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// True when the clock has run longer than `breach_weeks` weeks ([`breaches`]).
    pub fn is_breaching(&self, events: &[RTTClockEvent], now: Timestamp) -> bool {
        breaches(events, now, self.breach_weeks)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RTTClockEvent {
    pub id: Uuid,
    pub pathway_id: Uuid,
    pub kind: RTTEventKind,
    pub reason: Option<String>,
    pub event_at: Timestamp,
    pub created_at: Timestamp,
}

impl RTTClockEvent {
    pub fn started(pathway_id: Uuid) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            pathway_id,
            kind: RTTEventKind::Started,
            reason: None,
            event_at: now,
            created_at: now,
        }
    }

    pub fn paused(pathway_id: Uuid, reason: impl Into<String>) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            pathway_id,
            kind: RTTEventKind::Paused,
            reason: Some(reason.into()),
            event_at: now,
            created_at: now,
        }
    }

    pub fn resumed(pathway_id: Uuid) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            pathway_id,
            kind: RTTEventKind::Resumed,
            reason: None,
            event_at: now,
            created_at: now,
        }
    }

    pub fn stopped(pathway_id: Uuid, reason: impl Into<String>) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            pathway_id,
            kind: RTTEventKind::Stopped,
            reason: Some(reason.into()),
            event_at: now,
            created_at: now,
        }
    }
}

/// Seconds in a week: the RTT clock is counted in completed weeks.
pub const SECONDS_PER_WEEK: i64 = 7 * 24 * 3600;

/// The seconds an RTT clock has run (WPAS-10), or `None` when the total is too large for an `i64`.
///
/// Events MUST be sorted by `event_at` ascending. The clock runs from `Started` or `Resumed` until `Paused` or
/// `Stopped`, or, while it is still running at the end of the list, until `now`. The edges:
/// - a `Started` or `Resumed` while the clock is already running does not restart it: the earlier start stands,
///   so a repeated event never loses time already waited;
/// - a `Paused` while it is paused adds nothing;
/// - a `Stopped` closes the clock like a pause; it runs again only from a later `Resumed`, which only a
///   reinstatement within 90 days of a validation removal writes (FR-234 refuses every other move from stopped);
/// - an interval that ends before it starts (events recorded out of order) counts as no time, not negative time.
pub fn active_seconds(events: &[RTTClockEvent], now: Timestamp) -> Option<i64> {
    let mut total: i64 = 0;
    let mut running_since: Option<Timestamp> = None;
    let span = |from: Timestamp, to: Timestamp| to.duration_since(from).as_secs().max(0);
    for event in events {
        match event.kind {
            RTTEventKind::Started | RTTEventKind::Resumed => {
                running_since.get_or_insert(event.event_at);
            }
            RTTEventKind::Paused | RTTEventKind::Stopped => {
                if let Some(start) = running_since.take() {
                    total = total.checked_add(span(start, event.event_at))?;
                }
            }
        }
    }
    if let Some(start) = running_since {
        total = total.checked_add(span(start, now))?;
    }
    Some(total)
}

/// Sum the active intervals of an RTT clock and return the total in completed weeks (floor), by the rules of
/// [`active_seconds`]. Returns 0 if `events` is empty. A total too large for an `i64` is far more weeks than a
/// `u32` holds, so it is shown as the largest count (RCA-DECL-1: the figure is derived, not an input).
#[expect(
    clippy::integer_division,
    reason = "RCA-DIV-3: completed weeks are wanted, so the part of a week left over is dropped on purpose"
)]
pub fn compute_active_weeks(events: &[RTTClockEvent], now: Timestamp) -> u32 {
    match active_seconds(events, now) {
        // Never negative (each span is at least zero), so the conversion fails only above u32::MAX weeks.
        Some(seconds) => u32::try_from(seconds / SECONDS_PER_WEEK).unwrap_or(u32::MAX),
        None => u32::MAX,
    }
}

/// Whether a clock has run longer than `breach_weeks` (WPAS-10). "Within 18 weeks" means at most 18 × 7 days, so
/// a clock at 18 weeks and one second has breached, though its completed weeks still read 18. Compared in seconds,
/// not completed weeks: counting completed weeks would hide a breach for up to six days.
pub fn breaches(events: &[RTTClockEvent], now: Timestamp, breach_weeks: u32) -> bool {
    match active_seconds(events, now) {
        // u32::MAX weeks is about 2.6e15 seconds, well inside an i64, so the limit always exists (RCA-NONE-3).
        Some(seconds) => i64::from(breach_weeks)
            .checked_mul(SECONDS_PER_WEEK)
            .is_some_and(|limit| seconds > limit),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(now: Timestamp, weeks_ago: i32) -> Timestamp {
        now - crate::time::days(7 * weeks_ago)
    }

    fn event(pathway_id: Uuid, kind: RTTEventKind, event_at: Timestamp) -> RTTClockEvent {
        RTTClockEvent {
            id: Uuid::new_v4(),
            pathway_id,
            kind,
            reason: None,
            event_at,
            created_at: event_at,
        }
    }

    fn days(n: i64) -> jiff::SignedDuration {
        jiff::SignedDuration::from_hours(24 * n)
    }

    #[test]
    fn every_clock_move_is_allowed_or_refused_with_its_own_reason() {
        use RTTStatus::{Active, Paused, Stopped};
        let all = [Active, Paused, Stopped];
        let allowed = [
            (Active, Paused),
            (Active, Stopped),
            (Paused, Active),
            (Paused, Stopped),
        ];
        for from in all {
            for to in all {
                assert_eq!(
                    from.may_become(to),
                    allowed.contains(&(from, to)),
                    "{from:?} -> {to:?}"
                );
            }
        }
        for to in all {
            assert!(Stopped.refusal(to).contains("has stopped"), "{to:?}");
        }
        assert_eq!(Paused.refusal(Paused), "that RTT clock is already paused");
        assert_eq!(
            Active.refusal(Active),
            "that RTT clock is running, so it cannot be resumed"
        );
        assert_eq!(
            Active.refusal(Paused),
            "that move of the RTT clock is not allowed"
        );
    }

    #[test]
    fn a_clock_breaches_the_moment_it_passes_the_target_not_a_week_later() {
        let p = Uuid::new_v4();
        let start = Timestamp::now() - days(400);
        let ev = vec![event(p, RTTEventKind::Started, start)];
        let target = start + days(18 * 7);
        // Exactly 18 weeks: within the target.
        assert!(!breaches(&ev, target, 18));
        assert_eq!(compute_active_weeks(&ev, target), 18);
        // One second over: breached, though only 18 weeks are complete.
        let over = target + jiff::SignedDuration::from_secs(1);
        assert!(breaches(&ev, over, 18));
        assert_eq!(compute_active_weeks(&ev, over), 18);
        // 18 weeks and six days: the old rule (completed weeks > 18) said no breach.
        assert!(breaches(&ev, target + days(6), 18));
    }

    #[test]
    fn a_pause_holds_the_breach_back_by_exactly_its_length() {
        let p = Uuid::new_v4();
        let start = Timestamp::now() - days(400);
        let ev = vec![
            event(p, RTTEventKind::Started, start),
            event(p, RTTEventKind::Paused, start + days(10)),
            event(p, RTTEventKind::Resumed, start + days(24)),
        ];
        let target = start + days(18 * 7 + 14);
        assert!(!breaches(&ev, target, 18));
        assert!(breaches(
            &ev,
            target + jiff::SignedDuration::from_secs(1),
            18
        ));
    }

    #[test]
    fn a_repeated_start_or_resume_keeps_the_time_already_waited() {
        let p = Uuid::new_v4();
        let start = Timestamp::now() - days(400);
        let ev = vec![
            event(p, RTTEventKind::Started, start),
            event(p, RTTEventKind::Resumed, start + days(21)),
            event(p, RTTEventKind::Stopped, start + days(35)),
        ];
        assert_eq!(compute_active_weeks(&ev, Timestamp::now()), 5);
        // A second pause while paused adds nothing either.
        let ev = vec![
            event(p, RTTEventKind::Started, start),
            event(p, RTTEventKind::Paused, start + days(7)),
            event(p, RTTEventKind::Paused, start + days(14)),
            event(p, RTTEventKind::Resumed, start + days(21)),
            event(p, RTTEventKind::Stopped, start + days(28)),
        ];
        assert_eq!(compute_active_weeks(&ev, Timestamp::now()), 2);
    }

    #[test]
    fn a_stop_holds_the_clock_until_a_reinstatement_resumes_it() {
        let p = Uuid::new_v4();
        let start = Timestamp::now() - days(400);
        let stopped = vec![
            event(p, RTTEventKind::Started, start),
            event(p, RTTEventKind::Stopped, start + days(14)),
        ];
        assert_eq!(compute_active_weeks(&stopped, Timestamp::now()), 2);
        assert!(!breaches(&stopped, Timestamp::now(), 18));
        // A reinstatement (FR-173) resumes it at the instant it stopped: the time away is not taken off.
        let mut reinstated = stopped.clone();
        reinstated.push(event(p, RTTEventKind::Resumed, start + days(14)));
        let now = start + days(21);
        assert_eq!(compute_active_weeks(&reinstated, now), 3);
    }

    #[test]
    fn a_stop_before_its_start_counts_as_no_time_not_a_huge_one() {
        let p = Uuid::new_v4();
        let now = Timestamp::now();
        // Recorded out of order: stopped three weeks before it started.
        let events = vec![
            event(p, RTTEventKind::Started, at(now, 1)),
            event(p, RTTEventKind::Stopped, at(now, 4)),
        ];
        assert_eq!(compute_active_weeks(&events, now), 0);
    }

    #[test]
    fn a_closed_interval_counts_its_whole_weeks_and_an_open_one_runs_to_now() {
        let p = Uuid::new_v4();
        let now = Timestamp::now();
        // Three weeks, paused; resumed two weeks ago and still running.
        let events = vec![
            event(p, RTTEventKind::Started, at(now, 10)),
            event(p, RTTEventKind::Paused, at(now, 7)),
            event(p, RTTEventKind::Resumed, at(now, 2)),
        ];
        assert_eq!(compute_active_weeks(&events, now), 5);
    }

    #[test]
    fn test_compute_active_weeks_empty_returns_zero() {
        let now = Timestamp::now();
        assert_eq!(compute_active_weeks(&[], now), 0);
    }

    #[test]
    fn test_compute_active_weeks_started_no_stop() {
        let pathway_id = Uuid::new_v4();
        let now = Timestamp::now();
        let events = vec![event(pathway_id, RTTEventKind::Started, at(now, 20))];
        assert_eq!(compute_active_weeks(&events, now), 20);
    }

    #[test]
    fn test_compute_active_weeks_started_then_paused_after_5_weeks() {
        let pathway_id = Uuid::new_v4();
        let now = Timestamp::now();
        let started_at = at(now, 10);
        let paused_at = started_at + crate::time::days(7 * 5);
        let events = vec![
            event(pathway_id, RTTEventKind::Started, started_at),
            event(pathway_id, RTTEventKind::Paused, paused_at),
        ];
        assert_eq!(compute_active_weeks(&events, now), 5);
    }

    #[test]
    fn test_compute_active_weeks_pause_resume_seven_total() {
        // Started, run 2 weeks, Paused, 1 week gap, Resumed, run 5 weeks.
        // Total active = 7 weeks.
        let pathway_id = Uuid::new_v4();
        let now = Timestamp::now();
        let started_at = at(now, 20);
        let paused_at = started_at + crate::time::days(7 * 2);
        let resumed_at = paused_at + crate::time::days(7);
        let final_now = resumed_at + crate::time::days(7 * 5);
        let events = vec![
            event(pathway_id, RTTEventKind::Started, started_at),
            event(pathway_id, RTTEventKind::Paused, paused_at),
            event(pathway_id, RTTEventKind::Resumed, resumed_at),
        ];
        assert_eq!(compute_active_weeks(&events, final_now), 7);
    }

    #[test]
    fn test_compute_active_weeks_started_paused_resumed_stopped() {
        // 3 weeks active, paused, resumed, 4 weeks active, stopped. Total 7.
        let pathway_id = Uuid::new_v4();
        let started_at = Timestamp::now() - crate::time::days(7 * 30);
        let paused_at = started_at + crate::time::days(7 * 3);
        let resumed_at = paused_at + crate::time::days(7 * 2);
        let stopped_at = resumed_at + crate::time::days(7 * 4);
        let events = vec![
            event(pathway_id, RTTEventKind::Started, started_at),
            event(pathway_id, RTTEventKind::Paused, paused_at),
            event(pathway_id, RTTEventKind::Resumed, resumed_at),
            event(pathway_id, RTTEventKind::Stopped, stopped_at),
        ];
        // `now` after the stop should not affect the total.
        let now = stopped_at + crate::time::days(7 * 100);
        assert_eq!(compute_active_weeks(&events, now), 7);
    }

    #[test]
    fn test_is_breaching_true_at_20_weeks_with_threshold_18() {
        let now = Timestamp::now();
        let pathway = RTTPathway::new(Uuid::new_v4(), "cardiology", 18);
        let events = vec![event(pathway.id, RTTEventKind::Started, at(now, 20))];
        assert!(pathway.is_breaching(&events, now));
    }

    #[test]
    fn test_is_breaching_false_at_5_weeks_with_threshold_18() {
        let now = Timestamp::now();
        let pathway = RTTPathway::new(Uuid::new_v4(), "cardiology", 18);
        let events = vec![event(pathway.id, RTTEventKind::Started, at(now, 5))];
        assert!(!pathway.is_breaching(&events, now));
    }

    #[test]
    fn test_is_breaching_strictly_greater_than_threshold() {
        // At exactly 18 weeks, is_breaching must be false (uses `>`).
        let now = Timestamp::now();
        let pathway = RTTPathway::new(Uuid::new_v4(), "cardiology", 18);
        let events = vec![event(pathway.id, RTTEventKind::Started, at(now, 18))];
        assert!(!pathway.is_breaching(&events, now));
    }

    #[test]
    fn test_rtt_pathway_new_keeps_the_target_it_is_given() {
        let person_id = Uuid::new_v4();
        let p = RTTPathway::new(person_id, "orthopedics", 26);
        assert_eq!(p.person_id, person_id);
        assert_eq!(p.target_service, "orthopedics");
        assert_eq!(p.breach_weeks, 26);
        assert_eq!(p.status, RTTStatus::Active);
        assert!(p.stopped_at.is_none());
        assert_eq!(p.started_at, p.created_at);
        assert_eq!(p.created_at, p.updated_at);
    }

    #[test]
    fn test_rtt_clock_event_constructors() {
        let pathway_id = Uuid::new_v4();

        let s = RTTClockEvent::started(pathway_id);
        assert_eq!(s.kind, RTTEventKind::Started);
        assert_eq!(s.pathway_id, pathway_id);
        assert!(s.reason.is_none());

        let p = RTTClockEvent::paused(pathway_id, "patient request");
        assert_eq!(p.kind, RTTEventKind::Paused);
        assert_eq!(p.reason.as_deref(), Some("patient request"));

        let r = RTTClockEvent::resumed(pathway_id);
        assert_eq!(r.kind, RTTEventKind::Resumed);
        assert!(r.reason.is_none());

        let st = RTTClockEvent::stopped(pathway_id, "treated");
        assert_eq!(st.kind, RTTEventKind::Stopped);
        assert_eq!(st.reason.as_deref(), Some("treated"));
    }

    #[test]
    fn test_rtt_status_serde_roundtrip() {
        for s in [RTTStatus::Active, RTTStatus::Paused, RTTStatus::Stopped] {
            let json = serde_json::to_string(&s).expect("serialize");
            let back: RTTStatus = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, s);
        }
        assert_eq!(
            serde_json::to_string(&RTTStatus::Active).unwrap(),
            "\"active\""
        );
    }

    #[test]
    fn test_rtt_event_kind_serde_roundtrip() {
        for k in [
            RTTEventKind::Started,
            RTTEventKind::Paused,
            RTTEventKind::Resumed,
            RTTEventKind::Stopped,
        ] {
            let json = serde_json::to_string(&k).expect("serialize");
            let back: RTTEventKind = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, k);
        }
    }

    #[test]
    fn test_rtt_clock_event_serde_roundtrip() {
        let e = RTTClockEvent::paused(Uuid::new_v4(), "holiday");
        let json = serde_json::to_string(&e).expect("serialize");
        let back: RTTClockEvent = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.id, e.id);
        assert_eq!(back.pathway_id, e.pathway_id);
        assert_eq!(back.kind, RTTEventKind::Paused);
        assert_eq!(back.reason.as_deref(), Some("holiday"));
    }

    #[test]
    fn test_rtt_pathway_serde_roundtrip() {
        let p = RTTPathway::new(Uuid::new_v4(), "ent", 18);
        let json = serde_json::to_string(&p).expect("serialize");
        let back: RTTPathway = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.id, p.id);
        assert_eq!(back.person_id, p.person_id);
        assert_eq!(back.target_service, "ent");
        assert_eq!(back.breach_weeks, 18);
        assert_eq!(back.status, RTTStatus::Active);
        assert!(back.stopped_at.is_none());
    }

    #[test]
    fn the_clock_moves_only_as_allowed_and_each_refusal_says_why() {
        use RTTStatus::{Active, Paused, Stopped};
        let all = [Active, Paused, Stopped];
        let allowed = [
            (Active, Paused),
            (Active, Stopped),
            (Paused, Active),
            (Paused, Stopped),
        ];
        for from in all {
            for to in all {
                assert_eq!(
                    from.may_become(to),
                    allowed.contains(&(from, to)),
                    "{from:?} to {to:?}"
                );
            }
        }
        assert!(Stopped.refusal(Active).contains("stopped"));
        assert_eq!(Paused.refusal(Paused), "that RTT clock is already paused");
        assert_eq!(
            Active.refusal(Active),
            "that RTT clock is running, so it cannot be resumed"
        );
        assert_eq!(
            Active.refusal(Paused),
            "that move of the RTT clock is not allowed"
        );
    }
}
