//! RTT (Referral-To-Treatment) pathways — read-side projection for the
//! `/rtt` cockpit.
//!
//! Loads the 500 non-stopped pathways that started first, walks its `rtt_clock_events` to compute
//! weeks-waiting, and joins to the patient's name. The weeks-waiting
//! formula mirrors `crate::models::rtt::compute_active_weeks` on the PAS
//! Axum side — sum of unpaused intervals from `started`/`resumed` events
//! to either the next `paused`/`stopped` event or `now`.

use crate::models::patient::names_for;
use jiff::Timestamp;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct PathwayRecord {
    id: Uuid,
    person_id: Uuid,
    target_service: String,
    breach_weeks: i32,
    status: String,
}

#[derive(sqlx::FromRow)]
struct EventRecord {
    pathway_id: Uuid,
    kind: String,
    event_at: jiff_sqlx::Timestamp,
}

/// One row in the `/rtt` cockpit.
#[derive(Debug, Clone, Serialize)]
pub struct PathwayRow {
    pub pathway_id: Uuid,
    pub person_id: Uuid,
    pub patient_family: String,
    pub patient_given: String,
    pub target_service: String,
    pub status: String,
    pub weeks_waiting: u32,
    pub breach_weeks: u32,
    pub is_breaching: bool,
}

/// Every pathway that is not stopped, so that a page cut short by [`list_active_pathways`] can say so (TST-11).
pub async fn count_active_pathways(db: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM rtt_pathways WHERE status <> 'stopped'")
        .fetch_one(db)
        .await
}

/// Load the 500 non-stopped pathways that started first, compute weeks-waiting per pathway, and
/// return rows sorted worst-breach-first. The page renders the result
/// straight to a Lily `data-table`.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: the sort compares the difference of two u32 values widened to i64, which always fits"
)]
pub async fn list_active_pathways(db: &PgPool) -> axa::Result<Vec<PathwayRow>> {
    let pathways: Vec<PathwayRecord> = sqlx::query_as(
        "SELECT id, person_id, target_service, breach_weeks, status FROM rtt_pathways \
         WHERE status <> 'stopped' ORDER BY started_at ASC LIMIT 500",
    )
    .fetch_all(db)
    .await
    .map_err(axa::Error::wrap)?;
    if pathways.is_empty() {
        return Ok(Vec::new());
    }

    // Patient name lookup table and one batched clock-event query (avoiding an N+1 loop).
    let person_ids: Vec<Uuid> = pathways.iter().map(|p| p.person_id).collect();
    let pathway_ids: Vec<Uuid> = pathways.iter().map(|p| p.id).collect();
    let names = names_for(&person_ids, "/rtt").await?;
    let all_events: Vec<EventRecord> = sqlx::query_as(
        "SELECT pathway_id, kind, event_at FROM rtt_clock_events \
         WHERE pathway_id = ANY($1) ORDER BY pathway_id, event_at",
    )
    .bind(&pathway_ids)
    .fetch_all(db)
    .await
    .map_err(axa::Error::wrap)?;
    let mut events_by_pathway: std::collections::HashMap<Uuid, Vec<EventRecord>> =
        std::collections::HashMap::with_capacity(pathways.len());
    for ev in all_events {
        events_by_pathway.entry(ev.pathway_id).or_default().push(ev);
    }

    let now = Timestamp::now();
    let mut rows = Vec::with_capacity(pathways.len());
    for p in pathways {
        let events = events_by_pathway
            .get(&p.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let weeks = compute_active_weeks_from_models(events, now);
        // RCA-DECL-1: a negative threshold is read as none; `max(0)` leaves no other failure.
        let breach_weeks = u32::try_from(p.breach_weeks.max(0_i32)).unwrap_or(0);
        let (family, given) = names
            .get(&p.person_id)
            .cloned()
            .unwrap_or_else(|| ("(unknown)".into(), String::new()));
        rows.push(PathwayRow {
            pathway_id: p.id,
            person_id: p.person_id,
            patient_family: family,
            patient_given: given,
            target_service: p.target_service,
            status: p.status,
            weeks_waiting: weeks,
            breach_weeks,
            is_breaching: breaches_from_models(events, now, breach_weeks),
        });
    }

    // Worst breaches first (largest excess over threshold), then by raw
    // weeks waiting, then alphabetical on service.
    rows.sort_by(|a, b| {
        let a_excess = i64::from(a.weeks_waiting) - i64::from(a.breach_weeks);
        let b_excess = i64::from(b.weeks_waiting) - i64::from(b.breach_weeks);
        b_excess
            .cmp(&a_excess)
            .then_with(|| b.weeks_waiting.cmp(&a.weeks_waiting))
            .then_with(|| a.target_service.cmp(&b.target_service))
    });
    Ok(rows)
}

const SECONDS_PER_WEEK: i64 = 7 * 24 * 3600;

/// The seconds the clock has run, by the PAS's rules (`patient_administration_system_domain::models::rtt::
/// active_seconds`, WPAS-10): it runs from `started` or `resumed` to `paused` or `stopped`, or to `now`; a repeated
/// start keeps the earlier one; `stopped` closes it until a later `resumed` (a reinstatement); a span that ends before it starts is no time.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: each term is the span between two timestamps, at least zero and under 6.4e11 seconds, and there is one per event already held in memory, so the sum stays far below i64::MAX"
)]
fn active_seconds_from_models(events: &[EventRecord], now: Timestamp) -> i64 {
    let span = |from: Timestamp, to: Timestamp| to.duration_since(from).as_secs().max(0);
    let mut total_seconds: i64 = 0;
    let mut running_since: Option<Timestamp> = None;
    for e in events {
        match e.kind.as_str() {
            "started" | "resumed" => {
                running_since.get_or_insert(e.event_at.to_jiff());
            }
            "paused" | "stopped" => {
                if let Some(start) = running_since.take() {
                    total_seconds += span(start, e.event_at.to_jiff());
                }
            }
            _ => {} // unknown kind — ignore
        }
    }
    if let Some(start) = running_since {
        total_seconds += span(start, now);
    }
    total_seconds
}

/// Completed weeks the clock has run. Mirrors `compute_active_weeks` from the PAS Axum lib.
#[expect(
    clippy::integer_division,
    reason = "RCA-DIV-3: completed weeks are wanted, so the part of a week left over is dropped on purpose"
)]
fn compute_active_weeks_from_models(events: &[EventRecord], now: Timestamp) -> u32 {
    // Never negative; above u32::MAX weeks (not reachable inside the calendar) it reads as the largest count.
    u32::try_from(active_seconds_from_models(events, now) / SECONDS_PER_WEEK).unwrap_or(u32::MAX)
}

/// Whether the clock has run longer than `breach_weeks` weeks: at 18 weeks and one second an 18-week target is
/// breached, though only 18 weeks are complete. Mirrors `breaches` from the PAS Axum lib.
fn breaches_from_models(events: &[EventRecord], now: Timestamp, breach_weeks: u32) -> bool {
    i64::from(breach_weeks)
        .checked_mul(SECONDS_PER_WEEK)
        .is_some_and(|limit| active_seconds_from_models(events, now) > limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: &str, ts: &str) -> EventRecord {
        let parsed: Timestamp = ts.parse().expect("timestamp");
        EventRecord {
            pathway_id: Uuid::nil(),
            kind: kind.to_string(),
            event_at: jiff_sqlx::Timestamp::from(parsed),
        }
    }

    #[test]
    fn compute_active_weeks_handles_empty_pauses_stops_unknown_and_negative_spans() {
        let now: Timestamp = "2026-06-01T00:00:00Z".parse().expect("now");
        assert_eq!(compute_active_weeks_from_models(&[], now), 0);

        // Started -> paused (2 weeks), resumed -> stopped (1 week), plus unknown event ignored.
        let events = vec![
            ev("started", "2026-04-01T00:00:00Z"),
            ev("paused", "2026-04-15T00:00:00Z"),
            ev("unknown_event", "2026-04-20T00:00:00Z"),
            ev("resumed", "2026-05-01T00:00:00Z"),
            ev("stopped", "2026-05-08T00:00:00Z"),
        ];
        assert_eq!(compute_active_weeks_from_models(&events, now), 3);

        // Still active up to `now` (2 weeks).
        let open = vec![ev("started", "2026-05-18T00:00:00Z")];
        assert_eq!(compute_active_weeks_from_models(&open, now), 2);

        // Future start timestamp produces negative duration -> clamped to 0.
        let future = vec![ev("started", "2026-07-01T00:00:00Z")];
        assert_eq!(compute_active_weeks_from_models(&future, now), 0);
    }

    #[test]
    fn the_cockpit_flags_a_breach_the_moment_the_target_passes_and_keeps_an_earlier_start() {
        let start = "2026-01-01T00:00:00Z";
        let open = vec![ev("started", start)];
        let target: Timestamp = "2026-05-07T00:00:00Z".parse().expect("18 weeks on"); // 126 days
        assert!(!breaches_from_models(&open, target, 18));
        let over = target + jiff::SignedDuration::from_secs(1);
        assert!(breaches_from_models(&open, over, 18));
        assert_eq!(compute_active_weeks_from_models(&open, over), 18);
        // A repeated resume keeps the earlier start; the stop holds the clock.
        let events = vec![
            ev("started", start),
            ev("resumed", "2026-01-15T00:00:00Z"),
            ev("stopped", "2026-01-29T00:00:00Z"),
        ];
        assert_eq!(compute_active_weeks_from_models(&events, over), 4);
    }
}
