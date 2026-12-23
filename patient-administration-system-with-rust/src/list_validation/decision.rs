//! Part of [`super`]: decision.

use super::*;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt, Transact};

impl ListValidationService {
    /// A named person decides: `keep` the patient on the list, or `remove` them. Only when the patient said
    /// the care is no longer needed, or did not answer the letter by its date. Never for a patient who said
    /// they still need it or are unsure, and never on an urgent service.
    pub async fn decide(
        &self,
        campaign: Uuid,
        item: Uuid,
        decision: &str,
        decided_by: &str,
        note: Option<&str>,
        ctx: &UserContext,
    ) -> Result<Item> {
        if !["keep", "remove"].contains(&decision) {
            return Err(Error::validation("decision must be keep or remove"));
        }
        let by = crate::validation::named_person(
            decided_by,
            "a decision is made by a named person (decided_by)",
        )?
        .to_string();
        if note.is_some_and(|n| n.chars().count() > 500) {
            return Err(Error::validation("note must be at most 500 characters"));
        }
        let (decision_s, note_s, ctx) =
            (decision.to_string(), note.map(str::to_string), ctx.clone());
        self.db
            .in_txn::<_, ()>(|txn| {
                Box::pin(async move {
                    let r = txn
                        .one(Stmt::new("SELECT i.state, i.person_id, i.pathway_id, i.target_service, \
                                    COALESCE((SELECT k.answer FROM still_needed_checks k WHERE k.pathway_id = i.pathway_id \
                                        AND k.answer <> 'no_reply' AND k.answered_at >= c.created_at \
                                        ORDER BY k.answered_at DESC, k.id LIMIT 1), i.answer) AS answer, \
                                    (i.asked_at IS NOT NULL OR i.not_asked_reason IS NOT NULL) AS asked, \
                                    EXISTS (SELECT 1 FROM suspected_conditions s WHERE s.person_id = i.person_id \
                                        AND s.stop_reason IS NULL) AS suspected, \
                                    CASE WHEN i.state = 'answered' AND i.answer = 'no_longer_needed' THEN 'decision_due' \
                                         WHEN i.state = 'letter_sent' AND current_date > i.final_by THEN 'decision_due' END AS next, \
                                    EXISTS (SELECT 1 FROM follow_up_policies p WHERE p.service_type = i.target_service) AS urgent \
                             FROM validation_items i JOIN validation_campaigns c ON c.id = i.campaign_id \
                             WHERE i.id = $1 AND i.campaign_id = $2 FOR UPDATE OF i",
                            [item.into(), campaign.into()],
                        ))
.await?
                        .ok_or_else(|| Error::not_found(format!("item {item} in campaign {campaign}")))?;
                    let pathway: Uuid = r.col("pathway_id")?;
                    // Locked, so that a stop for treatment is either seen here or comes after the decision (FND-82).
                    let clock = txn
                        .one(Stmt::new(
                            "SELECT stopped_at IS NOT NULL AS stopped FROM rtt_pathways WHERE id = $1 FOR UPDATE",
                            [pathway.into()],
                        ))
                        .await?
                        .ok_or_else(|| Error::not_found(format!("pathway {pathway}")))?;
                    let row = DecisionRow {
                        state: r.col::<String>("state")?.parse()?,
                        answer: r.col("answer")?,
                        next: r.col("next")?,
                        urgent: r.col("urgent")?,
                        suspected: r.col("suspected")?,
                        asked: r.col("asked")?,
                        stopped: clock.col("stopped")?,
                    };
                    check_decision_allowed(&decision_s, &row)?;
                    let person: Uuid = r.col("person_id")?;
                    let service: String = r.col("target_service")?;
                    if decision_s == "keep" {
                        txn.run(Stmt::new("UPDATE validation_items SET state = 'kept', decided_by = $2, decided_at = now(), decision_note = $3 WHERE id = $1",
                            [item.into(), by.clone().into(), note_s.clone().into()],
                        ))
.await?;
                    } else {
                        remove_patient(txn, campaign, item, person, pathway, &service, &by, note_s.as_deref(), &ctx).await?;
                    }
                    AuditLogRepository::log_with(
                        txn,
                        "validation_item",
                        item,
                        &decision_s,
                        None,
                        Some(serde_json::json!({ "decided_by": by, "note": note_s })),
                        Some(&decision_s),
                        None,
                        &ctx,
                    )
                    .await?;
                    Ok(())
                })
            })
.await?;
        self.item(campaign, item).await
    }

    /// Undo a removal within [`REINSTATE_DAYS`]: the waiting-list entries go back to waiting and the clock
    /// continues from where it stopped, as if the patient had never left.
    pub async fn reinstate(
        &self,
        campaign: Uuid,
        item: Uuid,
        reinstated_by: &str,
        ctx: &UserContext,
    ) -> Result<Item> {
        let by = crate::validation::named_person(
            reinstated_by,
            "a reinstatement is made by a named person (reinstated_by)",
        )?
        .to_string();
        let ctx = ctx.clone();
        let reinstate_days = crate::arith::narrow::<i32, _>("reinstate days", REINSTATE_DAYS)?;
        self.db
            .in_txn::<_, ()>(|txn| {
                Box::pin(async move {
                    let r = txn
                        .one(Stmt::new("SELECT state, pathway_id, rtt_stop_event_at, removed_waitlist_ids, \
                                    removed_at > now() - make_interval(days => $3::int) AS in_time \
                             FROM validation_items WHERE id = $1 AND campaign_id = $2 FOR UPDATE",
                            [item.into(), campaign.into(), reinstate_days.into()],
                        ))
.await?
                        .ok_or_else(|| Error::not_found(format!("item {item} in campaign {campaign}")))?;
                    let state: ItemState = r.col::<String>("state")?.parse()?;
                    if state != ItemState::Removed {
                        return Err(Error::conflict(format!(
                            "only a removed item can be reinstated; this one is {state}"
                        )));
                    }
                    let in_time: Option<bool> = r.col("in_time")?;
                    if in_time != Some(true) {
                        return Err(Error::conflict(format!(
                            "a removal can be undone for {REINSTATE_DAYS} days; this one is older: add the patient again as a new referral"
                        )));
                    }
                    let pathway: Uuid = r.col("pathway_id")?;
                    let stopped: Timestamp = r.col("rtt_stop_event_at")?;
                    let entries: Vec<Uuid> = r.col("removed_waitlist_ids")?;
                    let was_paused = clock_before_removal(txn, pathway, stopped).await?;
                    txn.run(Stmt::new("UPDATE waitlist_entries SET status = 'waiting', updated_at = now() \
                         WHERE id = ANY($1) AND status = 'removed'",
                        [entries.clone().into()],
                    ))
.await?;
                    // The clock resumes at the instant it stopped, so the time away is not subtracted.
                    txn.run(Stmt::new("INSERT INTO rtt_clock_events (id, pathway_id, kind, reason, event_at, created_at) \
                         VALUES ($1,$2,'resumed','validation_reinstated',$3::timestamptz + interval '1 microsecond',now())",
                        [Uuid::new_v4().into(), pathway.into(), stopped.into()],
                    ))
.await?;
                    // A clock that was paused before the removal is paused again.
                    if was_paused {
                        txn.run(Stmt::new("INSERT INTO rtt_clock_events (id, pathway_id, kind, reason, event_at, created_at) \
                             VALUES ($1,$2,'paused','validation_reinstated',$3::timestamptz + interval '2 microseconds',now())",
                            [Uuid::new_v4().into(), pathway.into(), stopped.into()],
                        ))
.await?;
                    }
                    let status = if was_paused { "paused" } else { "active" };
                    txn.run(Stmt::new("UPDATE rtt_pathways SET status = $2, stopped_at = NULL, updated_at = now() WHERE id = $1",
                        [pathway.into(), status.into()],
                    ))
.await?;
                    txn.run(Stmt::new("UPDATE validation_items SET state = 'reinstated', reinstated_by = $2, reinstated_at = now() WHERE id = $1",
                        [item.into(), by.clone().into()],
                    ))
.await?;
                    AuditLogRepository::log_with(
                        txn,
                        "validation_item",
                        item,
                        "reinstated",
                        None,
                        Some(serde_json::json!({ "reinstated_by": by })),
                        Some("validation_reinstated"),
                        None,
                        &ctx,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "ValidationReinstated",
                        &serde_json::json!({ "item_id": item, "pathway_id": pathway }),
                    )
                    .await?;
                    Ok(())
                })
            })
.await?;
        self.item(campaign, item).await
    }
}

/// The clock as the removal at `stopped` found it: `true` when it was paused, `false` when it ran. Refused when it had
/// stopped before, or something has happened to it since: then the removal is not what stopped it.
async fn clock_before_removal(
    txn: &crate::db::sql::Txn,
    pathway: Uuid,
    stopped: Timestamp,
) -> Result<bool> {
    txn.one(Stmt::new(
        "SELECT id FROM rtt_pathways WHERE id = $1 FOR UPDATE",
        [pathway.into()],
    ))
    .await?;
    let events = txn
        .all(Stmt::new(
            "SELECT kind, reason, event_at FROM rtt_clock_events WHERE pathway_id = $1 \
             ORDER BY event_at DESC, created_at DESC LIMIT 2",
            [pathway.into()],
        ))
        .await?;
    let ours = match events.first() {
        Some(e) => {
            e.col::<Option<String>>("reason")?.as_deref() == Some("validation_removal")
                && e.col::<Timestamp>("event_at")? == stopped
        }
        None => false,
    };
    let before = events.get(1).map(|e| e.col::<String>("kind")).transpose()?;
    match before.as_deref() {
        Some("stopped") => {}
        before if ours => return Ok(before == Some("paused")),
        _ => {}
    }
    Err(Error::conflict(
        "the waiting-time clock was stopped by something other than this removal: it is not started again",
    ))
}

/// Remove the patient from the list in the caller's transaction: the waiting entries, the clock (stopped with
/// the reason `validation_removal`), the item, the audit rows and the outbox event.
#[expect(
    clippy::too_many_arguments,
    reason = "the parts of one removal as the caller holds them"
)]
async fn remove_patient(
    txn: &crate::db::sql::Txn,
    campaign: Uuid,
    item: Uuid,
    person: Uuid,
    pathway: Uuid,
    service: &str,
    by: &str,
    note: Option<&str>,
    ctx: &UserContext,
) -> Result<()> {
    let stopped_at = Timestamp::now();
    let removed = txn
                            .all(Stmt::new("UPDATE waitlist_entries SET status = 'removed', updated_at = now() \
                                 WHERE person_id = $1 AND target_service = $2 AND status = 'waiting' RETURNING id",
                                [person.into(), service.to_string().into()],
                            ))
.await?
                            .iter()
                            .map(|e| e.col::<Uuid>("id"))
                            .collect::<Result<Vec<_>>>()?;
    txn.run(Stmt::new(
        "INSERT INTO rtt_clock_events (id, pathway_id, kind, reason, event_at, created_at) \
                             VALUES ($1,$2,'stopped','validation_removal',$3,now())",
        [Uuid::new_v4().into(), pathway.into(), stopped_at.into()],
    ))
    .await?;
    txn.run(Stmt::new(
        "UPDATE rtt_pathways SET status = 'stopped', stopped_at = $2, updated_at = now() \
                             WHERE id = $1 AND stopped_at IS NULL",
        [pathway.into(), stopped_at.into()],
    ))
    .await?;
    txn.run(Stmt::new("UPDATE validation_items SET state = 'removed', decided_by = $2, decided_at = now(), \
                                    decision_note = $3, removed_at = $4, rtt_stop_event_at = $4, removed_waitlist_ids = $5 \
                             WHERE id = $1",
                            [
                                item.into(),
                                by.to_string().into(),
                                note.map(str::to_string).into(),
                                stopped_at.into(),
                                removed.clone().into(),
                            ],
                        ))
.await?;
    for entry in &removed {
        AuditLogRepository::log_with(
            txn,
            "waitlist_entry",
            *entry,
            "remove",
            None,
            Some(serde_json::json!({ "campaign_id": campaign, "decided_by": by })),
            Some("validation_removal"),
            None,
            ctx,
        )
        .await?;
    }
    AuditLogRepository::log_with(
        txn,
        "rtt_pathway",
        pathway,
        "stop",
        None,
        Some(serde_json::json!({ "reason": "validation_removal" })),
        Some("validation_removal"),
        None,
        ctx,
    )
    .await?;
    OutboxRepository::publish(
        txn,
        "ValidationRemoval",
        &serde_json::json!({ "item_id": item, "campaign_id": campaign, "pathway_id": pathway }),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn decide_rejects_note_over_500_chars_before_db() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = ListValidationService::new(
            pool.clone(),
            std::sync::Arc::new(crate::waits::WaitsService::new(pool)),
        );
        let long_note = "a".repeat(501);
        let err = svc
            .decide(
                Uuid::new_v4(),
                Uuid::new_v4(),
                "keep",
                "Dr A",
                Some(&long_note),
                &UserContext::system(),
            )
            .await
            .expect_err("overlong note must fail");
        assert!(matches!(err, Error::Validation(_)));
    }
}
