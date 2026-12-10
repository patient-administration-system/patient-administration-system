//! rtt — Referral-to-Treatment pathway and clock arithmetic.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RTTStatus {
    Active,
    Paused,
    Stopped,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RTTEventKind {
    Started,
    Paused,
    Resumed,
    Stopped,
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
    /// Default breach threshold in weeks (NHS RTT convention).
    pub const DEFAULT_BREACH_WEEKS: u32 = 18;

    pub fn new(person_id: Uuid, target_service: impl Into<String>) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4(),
            person_id,
            target_service: target_service.into(),
            breach_weeks: Self::DEFAULT_BREACH_WEEKS,
            status: RTTStatus::Active,
            started_at: now,
            stopped_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// True iff the active weeks waiting strictly exceeds `breach_weeks`.
    pub fn is_breaching(&self, events: &[RTTClockEvent], now: Timestamp) -> bool {
        compute_active_weeks(events, now) > self.breach_weeks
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

/// Sum the active intervals of an RTT clock and return the total in whole
/// weeks (floor).
///
/// Events MUST be sorted by `event_at` ascending. Returns 0 if `events` is
/// empty. The clock accrues time during intervals opened by `Started` or
/// `Resumed` and closed by `Paused` or `Stopped` (or, if the clock is still
/// open at the end of the list, by `now`).
pub fn compute_active_weeks(events: &[RTTClockEvent], now: Timestamp) -> u32 {
    if events.is_empty() {
        return 0;
    }

    // Seconds waited, summed with checked adds. A total too large for an i64 is far more weeks than a u32 holds,
    // so it is shown as the largest count (RCA-DECL-1: the figure is derived, not an input).
    let mut total_active_seconds: i64 = 0;
    let mut overflowed = false;
    let mut add = |total: &mut i64, seconds: i64| match total.checked_add(seconds) {
        Some(t) => *total = t,
        None => overflowed = true,
    };
    let mut active_since: Option<Timestamp> = None;

    for event in events {
        match event.kind {
            RTTEventKind::Started | RTTEventKind::Resumed => {
                active_since = Some(event.event_at);
            }
            RTTEventKind::Paused | RTTEventKind::Stopped => {
                if let Some(start) = active_since.take() {
                    add(
                        &mut total_active_seconds,
                        event.event_at.duration_since(start).as_secs(),
                    );
                }
            }
        }
    }

    if let Some(start) = active_since {
        add(
            &mut total_active_seconds,
            now.duration_since(start).as_secs(),
        );
    }

    if overflowed {
        return u32::MAX;
    }
    const SECONDS_PER_WEEK: i64 = 7 * 24 * 3600;
    // Events out of order can make the total negative: that is no time waited, not a huge one.
    u32::try_from(total_active_seconds / SECONDS_PER_WEEK).unwrap_or(0)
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
        let mut pathway = RTTPathway::new(Uuid::new_v4(), "cardiology");
        pathway.breach_weeks = 18;
        let events = vec![event(pathway.id, RTTEventKind::Started, at(now, 20))];
        assert!(pathway.is_breaching(&events, now));
    }

    #[test]
    fn test_is_breaching_false_at_5_weeks_with_threshold_18() {
        let now = Timestamp::now();
        let pathway = RTTPathway::new(Uuid::new_v4(), "cardiology");
        let events = vec![event(pathway.id, RTTEventKind::Started, at(now, 5))];
        assert!(!pathway.is_breaching(&events, now));
    }

    #[test]
    fn test_is_breaching_strictly_greater_than_threshold() {
        // At exactly 18 weeks, is_breaching must be false (uses `>`).
        let now = Timestamp::now();
        let pathway = RTTPathway::new(Uuid::new_v4(), "cardiology");
        let events = vec![event(pathway.id, RTTEventKind::Started, at(now, 18))];
        assert!(!pathway.is_breaching(&events, now));
    }

    #[test]
    fn test_rtt_pathway_new_defaults() {
        let person_id = Uuid::new_v4();
        let p = RTTPathway::new(person_id, "orthopedics");
        assert_eq!(p.person_id, person_id);
        assert_eq!(p.target_service, "orthopedics");
        assert_eq!(p.breach_weeks, 18);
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
        let p = RTTPathway::new(Uuid::new_v4(), "ent");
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
