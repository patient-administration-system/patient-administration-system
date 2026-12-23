//! rtt repository — RTTPathway and RTTClockEvent

use std::collections::HashMap;

use crate::db::sql::{Conn, Stmt, Table};
use uuid::Uuid;

use crate::db::entities::{rtt_clock_event, rtt_pathway};
use crate::models::rtt::{RTTClockEvent, RTTEventKind, RTTPathway, RTTStatus};
use crate::{Error, Result};

pub struct RttRepository;

impl RttRepository {
    pub async fn create_pathway<C: Conn>(conn: &C, p: &RTTPathway) -> Result<RTTPathway> {
        let am = pathway_to_row(p)?;
        am.insert(conn).await?;
        Ok(p.clone())
    }

    pub async fn find_pathway_by_id<C: Conn>(conn: &C, id: Uuid) -> Result<Option<RTTPathway>> {
        let m = conn
            .one_as::<rtt_pathway::Model>(Stmt::new(
                "SELECT * FROM rtt_pathways WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        m.map(pathway_from_model).transpose()
    }

    pub async fn list_pathways_by_patient<C: Conn>(
        conn: &C,
        person_id: Uuid,
    ) -> Result<Vec<RTTPathway>> {
        let rows = conn
            .all_as::<rtt_pathway::Model>(Stmt::new(
                "SELECT * FROM rtt_pathways WHERE person_id = $1",
                [person_id.into()],
            ))
            .await?;
        rows.into_iter().map(pathway_from_model).collect()
    }

    pub async fn create_event<C: Conn>(conn: &C, e: &RTTClockEvent) -> Result<RTTClockEvent> {
        let am = event_to_row(e);
        am.insert(conn).await?;
        Ok(e.clone())
    }

    pub async fn list_events_for_pathway<C: Conn>(
        conn: &C,
        pathway_id: Uuid,
    ) -> Result<Vec<RTTClockEvent>> {
        let rows = conn
            .all_as::<rtt_clock_event::Model>(Stmt::new(
                "SELECT * FROM rtt_clock_events WHERE pathway_id = $1 ORDER BY event_at",
                [pathway_id.into()],
            ))
            .await?;
        rows.into_iter().map(event_from_model).collect()
    }

    /// The clock events of many pathways in one read, each pathway's in time order. A pathway with no events has
    /// no entry. For a figure over every open pathway: one read per pathway does not scale to a waiting list.
    pub async fn events_for_pathways<C: Conn>(
        conn: &C,
        pathway_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<RTTClockEvent>>> {
        let rows = conn
            .all_as::<rtt_clock_event::Model>(Stmt::new(
                "SELECT * FROM rtt_clock_events WHERE pathway_id = ANY($1) ORDER BY event_at",
                [pathway_ids.to_vec().into()],
            ))
            .await?;
        let mut events: HashMap<Uuid, Vec<RTTClockEvent>> = HashMap::new();
        for row in rows {
            let event = event_from_model(row)?;
            events.entry(event.pathway_id).or_default().push(event);
        }
        Ok(events)
    }

    /// Every open pathway. Unbounded on purpose: a report over the waiting list must count the whole of it.
    /// Pathways changed in `[since, before)` (a start, pause, resume, stop or reinstatement), oldest change first
    /// (ties by id): `GET /api/rtt?updated_since=…` (TSC-6).
    pub async fn list_changed<C: Conn>(
        conn: &C,
        window: crate::paging::Window,
        rows: crate::paging::Rows,
    ) -> Result<Vec<RTTPathway>> {
        let found = conn
            .all_as::<rtt_pathway::Model>(Stmt::new(
                "SELECT * FROM rtt_pathways WHERE updated_at >= $1 AND ($5::uuid IS NULL OR (updated_at, id) > ($1, $5)) AND ($2::timestamptz IS NULL OR updated_at < $2) \
                 ORDER BY updated_at, id LIMIT $3 OFFSET $4",
                [
                    window.since.into(),
                    window.before.into(),
                    rows.fetch()?.into(),
                    rows.offset()?.into(), window.after.into(),
                ],
            ))
            .await?;
        found.into_iter().map(pathway_from_model).collect()
    }

    pub async fn open_pathways<C: Conn>(conn: &C) -> Result<Vec<RTTPathway>> {
        let rows = conn
            .all_as::<rtt_pathway::Model>(Stmt::text(
                "SELECT * FROM rtt_pathways WHERE stopped_at IS NULL".to_string(),
            ))
            .await?;
        rows.into_iter().map(pathway_from_model).collect()
    }
}

// --- conversion helpers ---

pub(crate) fn rtt_status_to_str(s: RTTStatus) -> &'static str {
    match s {
        RTTStatus::Active => "active",
        RTTStatus::Paused => "paused",
        RTTStatus::Stopped => "stopped",
    }
}

pub(crate) fn rtt_status_from_str(s: &str) -> Result<RTTStatus> {
    match s {
        "active" => Ok(RTTStatus::Active),
        "paused" => Ok(RTTStatus::Paused),
        "stopped" => Ok(RTTStatus::Stopped),
        other => Err(Error::internal(format!("unknown rtt status: {other}"))),
    }
}

pub(crate) fn rtt_event_kind_to_str(k: RTTEventKind) -> &'static str {
    match k {
        RTTEventKind::Started => "started",
        RTTEventKind::Paused => "paused",
        RTTEventKind::Resumed => "resumed",
        RTTEventKind::Stopped => "stopped",
    }
}

pub(crate) fn rtt_event_kind_from_str(s: &str) -> Result<RTTEventKind> {
    match s {
        "started" => Ok(RTTEventKind::Started),
        "paused" => Ok(RTTEventKind::Paused),
        "resumed" => Ok(RTTEventKind::Resumed),
        "stopped" => Ok(RTTEventKind::Stopped),
        other => Err(Error::internal(format!("unknown rtt event kind: {other}"))),
    }
}

fn pathway_to_row(p: &RTTPathway) -> Result<rtt_pathway::Model> {
    let breach_weeks_i32: i32 = p.breach_weeks.try_into().map_err(|_| {
        Error::internal(format!(
            "breach_weeks {} does not fit in i32",
            p.breach_weeks
        ))
    })?;
    Ok(rtt_pathway::Model {
        id: p.id,
        person_id: p.person_id,
        target_service: p.target_service.clone(),
        breach_weeks: breach_weeks_i32,
        status: rtt_status_to_str(p.status).to_string(),
        started_at: p.started_at,
        stopped_at: p.stopped_at,
        created_at: p.created_at,
        updated_at: p.updated_at,
    })
}

fn pathway_from_model(m: rtt_pathway::Model) -> Result<RTTPathway> {
    let breach_weeks: u32 = m.breach_weeks.try_into().map_err(|_| {
        Error::internal(format!(
            "breach_weeks {} is negative; cannot convert to u32",
            m.breach_weeks
        ))
    })?;
    Ok(RTTPathway {
        id: m.id,
        person_id: m.person_id,
        target_service: m.target_service,
        breach_weeks,
        status: rtt_status_from_str(&m.status)?,
        started_at: m.started_at,
        stopped_at: m.stopped_at,
        created_at: m.created_at,
        updated_at: m.updated_at,
    })
}

fn event_to_row(e: &RTTClockEvent) -> rtt_clock_event::Model {
    rtt_clock_event::Model {
        id: e.id,
        pathway_id: e.pathway_id,
        kind: rtt_event_kind_to_str(e.kind).to_string(),
        reason: e.reason.clone(),
        event_at: e.event_at,
        created_at: e.created_at,
    }
}

fn event_from_model(m: rtt_clock_event::Model) -> Result<RTTClockEvent> {
    Ok(RTTClockEvent {
        id: m.id,
        pathway_id: m.pathway_id,
        kind: rtt_event_kind_from_str(&m.kind)?,
        reason: m.reason,
        event_at: m.event_at,
        created_at: m.created_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rtt_pathway_roundtrip_via_row() {
        let p = RTTPathway::new(Uuid::new_v4(), "cardiology", 18);
        let am = pathway_to_row(&p).expect("to active model");
        let m = rtt_pathway::Model {
            id: am.id,
            person_id: am.person_id,
            target_service: am.target_service.clone(),
            breach_weeks: am.breach_weeks,
            status: am.status.clone(),
            started_at: am.started_at,
            stopped_at: am.stopped_at,
            created_at: am.created_at,
            updated_at: am.updated_at,
        };
        let back = pathway_from_model(m).expect("from model");
        assert_eq!(back.id, p.id);
        assert_eq!(back.breach_weeks, 18);
        assert_eq!(back.status, RTTStatus::Active);
        assert_eq!(back.target_service, "cardiology");
    }

    #[test]
    fn every_status_and_event_kind_round_trips_through_its_text_and_unknown_text_is_refused() {
        for s in [RTTStatus::Active, RTTStatus::Paused, RTTStatus::Stopped] {
            assert_eq!(rtt_status_from_str(rtt_status_to_str(s)).unwrap(), s);
        }
        for k in [
            RTTEventKind::Started,
            RTTEventKind::Paused,
            RTTEventKind::Resumed,
            RTTEventKind::Stopped,
        ] {
            assert_eq!(
                rtt_event_kind_from_str(rtt_event_kind_to_str(k)).unwrap(),
                k
            );
        }
        assert!(rtt_status_from_str("waiting").is_err());
        assert!(rtt_event_kind_from_str("rewound").is_err());

        // Overflow u32 -> i32 in pathway_to_row and negative i32 -> u32 in pathway_from_model.
        let mut p = RTTPathway::new(Uuid::new_v4(), "cardiology", 18);
        p.breach_weeks = u32::MAX;
        assert!(pathway_to_row(&p).is_err());

        let now = jiff::Timestamp::now();
        let bad_model = rtt_pathway::Model {
            id: Uuid::new_v4(),
            person_id: Uuid::new_v4(),
            target_service: "cardiology".into(),
            breach_weeks: -1,
            status: "active".into(),
            started_at: now,
            stopped_at: None,
            created_at: now,
            updated_at: now,
        };
        assert!(pathway_from_model(bad_model).is_err());
    }
}
