//! Part of [`super`]: webhooks.

use super::*;
use crate::db::sql::{Conn, Transact};
use axum::response::IntoResponse;

#[derive(Debug, Deserialize)]
pub struct MergeWebhookBody {
    pub source_id: Uuid,
    pub target_id: Uuid,
    #[serde(default)]
    pub event_id: Option<Uuid>,
}

pub(super) const SIG_HEADER: &str = "x-upstream-signature";

/// Verify HMAC-SHA256 signature `sha256=<hex>` over `body` keyed by `secret`.
/// Constant-time comparison via the `hmac::Mac::verify_slice` path.
pub(super) fn verify_hmac(secret: &[u8], body: &[u8], header_value: &str) -> Result<(), Error> {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;
    let provided_hex = header_value
        .strip_prefix("sha256=")
        .ok_or_else(|| Error::upstream("X-Upstream-Signature must start with sha256="))?;
    let provided = hex_decode(provided_hex)
        .ok_or_else(|| Error::upstream("X-Upstream-Signature is not valid hex"))?;
    let mut mac = <Hmac<Sha256>>::new_from_slice(secret)
        .map_err(|_| Error::config("HMAC secret is empty"))?;
    mac.update(body);
    mac.verify_slice(&provided)
        .map_err(|_| Error::upstream("HMAC signature mismatch"))
}

pub(super) fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len().div_ceil(2));
    let (pairs, _) = s.as_bytes().as_chunks::<2>();
    for &[hi, lo] in pairs {
        let hi = u8::try_from(char::from(hi).to_digit(16)?).ok()?;
        let lo = u8::try_from(char::from(lo).to_digit(16)?).ok()?;
        out.push((hi << 4_i32) | lo);
    }
    Some(out)
}

/// The id under which a merge is applied once: the one in the signed body, or else one made from the pair. An id in a
/// header is not used, because the signature does not cover it: a replay under another header would look new (FND-50).
fn event_id_of(body: &MergeWebhookBody) -> Uuid {
    body.event_id.unwrap_or_else(|| {
        Uuid::new_v5(
            &Uuid::NAMESPACE_OID,
            format!("{}|{}", body.source_id, body.target_id).as_bytes(),
        )
    })
}

/// Where a merge can come from, as `upstream_inbox.source` keeps it (QUAL-28).
pub const MERGE_SOURCES: [&str; 3] = [PERSON_SERVICE, WORKER_SERVICE, HL7_A40];
pub(crate) const PERSON_SERVICE: &str = "person_service";
pub(crate) const WORKER_SERVICE: &str = "worker_service";
pub(crate) const HL7_A40: &str = "hl7_a40";

async fn record_inbox_tx(
    txn: &crate::db::sql::Txn,
    event_id: Uuid,
    source: &str,
) -> Result<bool, Error> {
    let sql = crate::db::sql::Stmt::new(
        "INSERT INTO upstream_inbox (event_id, source) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        [event_id.into(), source.into()],
    );
    let result = txn.run(sql).await?;
    Ok(result.rows_affected() > 0)
}

/// Tables with a plain `person_id` column and no per-person uniqueness constraint.
const PLAIN_PERSON_TABLES: &[&str] = &[
    "encounters",
    "appointments",
    "appointment_series",
    "referrals",
    "waitlist_entries",
    "rtt_pathways",
    "generated_letters",
    "accounts",
    "consents",
    "coverages",
    "bed_occupancy_events",
    "bed_reservations",
    "contact_problem_resolutions",
    "follow_up_tasks",
    "identity_proofings",
    "inbound_replies",
    "inbound_texts",
    "interpreter_cancellations",
    "interpreter_requests",
    "pifu_requests",
    "rebook_offers",
    "record_holds",
    "reply_tokens",
    "retention_dispositions",
    "slot_proposals",
    "staff_call_tasks",
    "still_needed_checks",
    "support_flags",
    "suspected_conditions",
    "transport_bookings",
    "validation_items",
    "work_items",
];

/// Tables where `person_id` is the PRIMARY KEY: move source row only when target has no row yet.
const PK_PERSON_TABLES: &[&str] = &[
    "patient_communication_profiles",
    "person_demographics",
    "transport_eligibility",
    "transport_consents",
    "whatsapp_optins",
];

async fn audit_merge_rows(
    txn: &crate::db::sql::Txn,
    table: &str,
    source_id: Uuid,
    target_id: Uuid,
    rows: u64,
    ctx: &crate::db::repositories::audit::UserContext,
) -> Result<(), Error> {
    if rows > 0 {
        crate::db::repositories::audit::AuditLogRepository::log(
            txn,
            table,
            source_id,
            "upstream_person_merged",
            Some(serde_json::json!({ "person_id": source_id })),
            Some(serde_json::json!({
                "person_id": target_id,
                "rows_rewritten": rows,
            })),
            ctx,
        )
        .await?;
    }
    Ok(())
}

/// End each active cover of the retired record that the surviving one also has, because one person can have a policy in
/// force only once (FND-77). It moves with the rest as an ended one. An account it was attached to keeps its cover.
async fn end_duplicate_cover(
    txn: &crate::db::sql::Txn,
    src: Uuid,
    dst: Uuid,
    ctx: &crate::db::repositories::audit::UserContext,
) -> Result<(), Error> {
    use crate::db::row::RowExt;
    let ended = txn
        .all(crate::db::sql::Stmt::new(
            "UPDATE coverages s SET status = 'cancelled', updated_at = now(), \
               end_date = GREATEST(s.start_date, LEAST(COALESCE(s.end_date, current_date), current_date)) \
             FROM coverages t \
             WHERE s.person_id = $2 AND s.status = 'active' AND t.person_id = $1 AND t.status = 'active' \
               AND t.payor_name = s.payor_name AND t.policy_number = s.policy_number \
             RETURNING s.id, s.account_id, t.id AS kept_id",
            [dst.into(), src.into()],
        ))
        .await?;
    for row in ended {
        let (id, kept): (Uuid, Uuid) = (row.col("id")?, row.col("kept_id")?);
        txn.run(crate::db::sql::Stmt::new(
            "UPDATE coverages SET account_id = $2, updated_at = now() WHERE id = $1 AND account_id IS NULL AND $2 IS NOT NULL",
            [kept.into(), row.col::<Option<Uuid>>("account_id")?.into()],
        ))
        .await?;
        crate::db::repositories::audit::AuditLogRepository::log(
            txn,
            "coverage",
            id,
            "end_duplicate_on_merge",
            Some(serde_json::json!({ "status": "active", "person_id": src })),
            Some(serde_json::json!({ "status": "cancelled", "same_policy_as": kept })),
            ctx,
        )
        .await?;
    }
    Ok(())
}

/// One person can act for a patient under one authority only, or ending it would leave the other in force (FND-107). Where
/// both records have one for the same pair, the retired record's ends, and the other allows what both did, until the first
/// of the two ends. With nothing in common both end, and staff ask again (FND-158).
async fn join_proxy_grants(
    txn: &crate::db::sql::Txn,
    src: Uuid,
    dst: Uuid,
    ctx: &crate::db::repositories::audit::UserContext,
) -> Result<(), Error> {
    use crate::db::row::RowExt;
    let pairs = txn
        .all(crate::db::sql::Stmt::new(
            "SELECT s.id, t.id AS kept_id, s.scopes, t.scopes AS kept_scopes, LEAST(s.expires_at, t.expires_at) AS until \
             FROM proxy_authorities s JOIN proxy_authorities t \
               ON (s.person_id = $2 AND t.person_id = $1 AND t.proxy_person_id = s.proxy_person_id) \
               OR (s.proxy_person_id = $2 AND t.proxy_person_id = $1 AND t.person_id = s.person_id) \
             WHERE s.revoked_at IS NULL AND t.revoked_at IS NULL AND s.expires_at > now() AND t.expires_at > now() \
             ORDER BY s.id, t.id",
            [dst.into(), src.into()],
        ))
        .await?;
    for row in pairs {
        let (id, kept): (Uuid, Uuid) = (row.col("id")?, row.col("kept_id")?);
        let until: jiff::Timestamp = row.col("until")?;
        let theirs: Vec<String> = row.col("scopes")?;
        let mut both: Vec<String> = row.col("kept_scopes")?;
        both.retain(|scope| theirs.contains(scope));
        let mut ended = vec![id];
        if both.is_empty() {
            ended.push(kept);
        } else {
            txn.run(crate::db::sql::Stmt::new(
                "UPDATE proxy_authorities SET scopes = $2, expires_at = $3 WHERE id = $1",
                [kept.into(), both.clone().into(), until.into()],
            ))
            .await?;
        }
        txn.run(crate::db::sql::Stmt::new(
            "UPDATE proxy_authorities SET revoked_at = now(), revoked_by = 'person-merge' \
             WHERE id = ANY($1) AND revoked_at IS NULL",
            [ended.clone().into()],
        ))
        .await?;
        crate::db::repositories::audit::AuditLogRepository::log(
            txn,
            "proxy_authority",
            id,
            "end_duplicate_on_merge",
            Some(serde_json::json!({ "scopes": theirs })),
            Some(serde_json::json!({
                "ended": ended, "same_pair_as": kept, "scopes_left": both, "expires_at": until,
            })),
            ctx,
        )
        .await?;
    }
    Ok(())
}

/// Move what a retired record refused to the surviving one. Where both have a row, the refusal wins: one still in force on
/// either record is in force afterwards. How many rows moved.
async fn move_refusals(
    txn: &crate::db::sql::Txn,
    table: &'static str,
    what: &'static str,
    src: Uuid,
    dst: Uuid,
) -> Result<u64, Error> {
    let subjects = || {
        [
            format!("person:{dst}").into(),
            format!("person:{src}").into(),
        ]
    };
    txn.run(crate::db::sql::Stmt::new(
        format!(
            "UPDATE {table} t SET resumed_at = NULL WHERE t.subject = $1 AND t.resumed_at IS NOT NULL \
               AND EXISTS (SELECT 1 FROM {table} s WHERE s.subject = $2 AND s.{what} = t.{what} AND s.resumed_at IS NULL)"
        ),
        subjects(),
    ))
    .await?;
    txn.run(crate::db::sql::Stmt::new(
        format!(
            "DELETE FROM {table} s WHERE s.subject = $2 \
               AND EXISTS (SELECT 1 FROM {table} t WHERE t.subject = $1 AND t.{what} = s.{what})"
        ),
        subjects(),
    ))
    .await?;
    let moved = txn
        .run(crate::db::sql::Stmt::new(
            format!("UPDATE {table} SET subject = $1 WHERE subject = $2"),
            subjects(),
        ))
        .await?;
    Ok(moved.rows_affected())
}

/// Rewrite every PAS-owned `person_id`, `proxy_person_id`, and `message_optouts` subject referencing
/// the merge source to point at the merge target, in one DB transaction together with
/// `upstream_inbox` deduplication so a failed merge rolls back cleanly and can be retried.
pub(crate) async fn apply_person_merge(
    db: &crate::db::sql::Pool,
    event_id: Uuid,
    source: &'static str,
    outcome: &MergeOutcome,
    ctx: &crate::db::repositories::audit::UserContext,
) -> Result<bool, Error> {
    let outcome = outcome.clone();
    let ctx = ctx.clone();
    db.in_txn::<_, bool>(|txn| {
        Box::pin(async move {
            if !record_inbox_tx(txn, event_id, source).await? {
                return Ok(false);
            }
            let (src, dst) = (outcome.source_id, outcome.target_id);
            txn.run(crate::db::sql::Stmt::new(
                "DELETE FROM person_merges_under_way WHERE source_id = $1",
                [src.into()],
            ))
            .await?;
            // The audit log keeps the old number: UPDATE person_retired_ids says whose it is now.
            crate::retired_ids::follow(txn, src, dst).await?;
            let stamped = updated_at_tables(txn).await?;
            let touch = |table: &str| touch(&stamped, table);
            end_duplicate_cover(txn, src, dst, &ctx).await?;
            crate::contact::merge::merge_profiles(txn, src, dst, &ctx).await?;
            for table in PLAIN_PERSON_TABLES {
                let r = txn
                    .run(crate::db::sql::Stmt::new(
                        format!(
                            "UPDATE {table} SET person_id = $1{} WHERE person_id = $2",
                            touch(table)
                        ),
                        [dst.into(), src.into()],
                    ))
                    .await?;
                audit_merge_rows(txn, table, src, dst, r.rows_affected(), &ctx).await?;
            }
            // Whose policy it is may be another person than the patient, a parent for instance (FND-179).
            let r = txn
                .run(crate::db::sql::Stmt::new(
                    "UPDATE coverages SET subscriber_id = $1, updated_at = now() WHERE subscriber_id = $2",
                    [dst.into(), src.into()],
                ))
                .await?;
            audit_merge_rows(txn, "coverage_subscribers", src, dst, r.rows_affected(), &ctx).await?;
            // An opt-in to WhatsApp taken back on the retired record after it was given on the other is taken back.
            txn.run(crate::db::sql::Stmt::new(
                "UPDATE whatsapp_optins t SET withdrawn_at = s.withdrawn_at FROM whatsapp_optins s \
                 WHERE t.person_id = $1 AND s.person_id = $2 AND t.withdrawn_at IS NULL AND s.withdrawn_at > t.opted_in_at",
                [dst.into(), src.into()],
            ))
            .await?;
            // And so is consent to give their address to the transport provider (FND-157).
            txn.run(crate::db::sql::Stmt::new(
                "UPDATE transport_consents t SET withdrawn_at = s.withdrawn_at FROM transport_consents s \
                 WHERE t.person_id = $1 AND s.person_id = $2 AND t.withdrawn_at IS NULL AND s.withdrawn_at > t.recorded_at",
                [dst.into(), src.into()],
            ))
            .await?;
            for table in PK_PERSON_TABLES {
                let r = txn
                    .run(crate::db::sql::Stmt::new(
                        format!(
                            "UPDATE {table} SET person_id = $1{} WHERE person_id = $2 \
                             AND NOT EXISTS (SELECT 1 FROM {table} WHERE person_id = $1)",
                            touch(table)
                        ),
                        [dst.into(), src.into()],
                    ))
                    .await?;
                audit_merge_rows(txn, table, src, dst, r.rows_affected(), &ctx).await?;
            }
            // Partial-unique / composite-unique tables: resolve conflicts before rewriting.
            txn.run(crate::db::sql::Stmt::new(
                "UPDATE standby_entries s SET active = false, updated_at = now() \
                 WHERE s.person_id = $2 AND s.active \
                   AND EXISTS (SELECT 1 FROM standby_entries t WHERE t.person_id = $1 AND t.active AND t.service_type = s.service_type)",
                [dst.into(), src.into()],
            ))
            .await?;
            let r = txn
                .run(crate::db::sql::Stmt::new(
                    "UPDATE standby_entries SET person_id = $1, updated_at = now() WHERE person_id = $2",
                    [dst.into(), src.into()],
                ))
                .await?;
            audit_merge_rows(txn, "standby_entries", src, dst, r.rows_affected(), &ctx).await?;

            txn.run(crate::db::sql::Stmt::new(
                "UPDATE reasonable_adjustments s SET ended_at = now(), ended_by = 'person-merge', updated_at = now() \
                 WHERE s.person_id = $2 AND s.ended_at IS NULL \
                   AND EXISTS (SELECT 1 FROM reasonable_adjustments t WHERE t.person_id = $1 AND t.ended_at IS NULL AND t.code = s.code)",
                [dst.into(), src.into()],
            ))
            .await?;
            let r = txn
                .run(crate::db::sql::Stmt::new(
                    "UPDATE reasonable_adjustments SET person_id = $1, updated_at = now() WHERE person_id = $2",
                    [dst.into(), src.into()],
                ))
                .await?;
            audit_merge_rows(
                txn,
                "reasonable_adjustments",
                src,
                dst,
                r.rows_affected(),
                &ctx,
            )
            .await?;

            let r = txn
                .run(crate::db::sql::Stmt::new(
                    "UPDATE pifu_episodes s SET person_id = $1 WHERE s.person_id = $2 \
                     AND (s.status <> 'active' OR NOT EXISTS (SELECT 1 FROM pifu_episodes t WHERE t.person_id = $1 AND t.status = 'active' AND t.service_type = s.service_type))",
                    [dst.into(), src.into()],
                ))
                .await?;
            audit_merge_rows(txn, "pifu_episodes", src, dst, r.rows_affected(), &ctx).await?;

            let r = txn
                .run(crate::db::sql::Stmt::new(
                    "UPDATE slot_offers s SET person_id = $1 WHERE s.person_id = $2 \
                     AND NOT EXISTS (SELECT 1 FROM slot_offers t WHERE t.person_id = $1 AND t.release_id = s.release_id)",
                    [dst.into(), src.into()],
                ))
                .await?;
            audit_merge_rows(txn, "slot_offers", src, dst, r.rows_affected(), &ctx).await?;

            // proxy_authorities enforces CHECK (proxy_person_id <> person_id): revoke any pair that would become self-proxy.
            txn.run(crate::db::sql::Stmt::new(
                "UPDATE proxy_authorities SET revoked_at = now(), revoked_by = 'person-merge' \
                 WHERE revoked_at IS NULL AND ((person_id = $2 AND proxy_person_id = $1) OR (person_id = $1 AND proxy_person_id = $2))",
                [dst.into(), src.into()],
            ))
            .await?;
            join_proxy_grants(txn, src, dst, &ctx).await?;
            let r1 = txn
                .run(crate::db::sql::Stmt::new(
                    "UPDATE proxy_authorities SET person_id = $1 WHERE person_id = $2 AND proxy_person_id <> $1",
                    [dst.into(), src.into()],
                ))
                .await?;
            let r2 = txn
                .run(crate::db::sql::Stmt::new(
                    "UPDATE proxy_authorities SET proxy_person_id = $1 WHERE proxy_person_id = $2 AND person_id <> $1",
                    [dst.into(), src.into()],
                ))
                .await?;
            let total_proxy = r1.rows_affected().checked_add(r2.rows_affected()).unwrap_or(u64::MAX);
            audit_merge_rows(txn, "proxy_authorities", src, dst, total_proxy, &ctx).await?;

            // NFR-15: a STOP, or a refusal of surveys or experiments, by either record holds after the merge.
            for (table, what) in [
                ("message_optouts", "channel"),
                ("message_kind_refusals", "kind"),
            ] {
                let rows = move_refusals(txn, table, what, src, dst).await?;
                audit_merge_rows(txn, table, src, dst, rows, &ctx).await?;
            }
            // The two records may have asked for different interpreters, or one for none.
            crate::interpreter::follow_need(txn, dst).await?;

            Ok(true)
        })
    })
    .await
}

/// The tables that keep `updated_at`. A row a merge moves to the surviving person or worker has changed, so a "what
/// changed since" poll must see it (TSC-6). Read from the schema inside the merge, so a table that gains the column
/// later is covered with no change here.
async fn updated_at_tables(txn: &crate::db::sql::Txn) -> Result<Vec<String>, Error> {
    txn.all(crate::db::sql::Stmt::text(
        "SELECT table_name::text AS t FROM information_schema.columns \
         WHERE table_schema = current_schema() AND column_name = 'updated_at'"
            .to_string(),
    ))
    .await?
    .iter()
    .map(|r| crate::db::row::RowExt::col::<String>(r, "t"))
    .collect()
}

/// `, updated_at = now()` for a table in `stamped`, nothing for another.
fn touch(stamped: &[String], table: &str) -> &'static str {
    if stamped.iter().any(|t| t == table) {
        ", updated_at = now()"
    } else {
        ""
    }
}

async fn apply_worker_merge(
    db: &crate::db::sql::Pool,
    event_id: Uuid,
    source: &'static str,
    outcome: &MergeOutcome,
    ctx: &crate::db::repositories::audit::UserContext,
) -> Result<bool, Error> {
    let outcome = outcome.clone();
    let ctx = ctx.clone();
    db.in_txn::<_, bool>(|txn| {
        Box::pin(async move {
            use crate::db::repositories::audit::AuditLogRepository;
            if !record_inbox_tx(txn, event_id, source).await? {
                return Ok(false);
            }
            let stamped = updated_at_tables(txn).await?;
            for (table, column) in [
                ("encounters", "worker_id"),
                ("appointments", "worker_id"),
                ("appointment_series", "worker_id"),
                ("admissions", "admitting_worker_id"),
                ("discharges", "discharging_worker_id"),
                ("referrals", "referring_worker_id"),
                ("staff_absences", "owner_id"),
            ] {
                let sql = crate::db::sql::Stmt::new(
                    format!(
                        "UPDATE {table} SET {column} = $1{} WHERE {column} = $2{}",
                        touch(&stamped, table),
                        // The id of a room is not a worker's.
                        if column == "owner_id" { " AND owner_kind = 'practitioner'" } else { "" }
                    ),
                    [outcome.target_id.into(), outcome.source_id.into()],
                );
                let result = txn.run(sql).await?;
                if result.rows_affected() > 0 {
                    AuditLogRepository::log(
                        txn,
                        table,
                        outcome.source_id,
                        "upstream_worker_merged",
                        Some(serde_json::json!({ column: outcome.source_id })),
                        Some(serde_json::json!({
                            column: outcome.target_id,
                            "rows_rewritten": result.rows_affected(),
                        })),
                        &ctx,
                    )
                    .await?;
                }
            }
            // Schedules owned by a practitioner carry worker UUID in `owner_id`.
            let sched = txn
                .run(crate::db::sql::Stmt::new(
                    format!(
                        "UPDATE schedules SET owner_id = $1{} WHERE owner_kind = 'practitioner' AND owner_id = $2",
                        touch(&stamped, "schedules")
                    ),
                    [outcome.target_id.into(), outcome.source_id.into()],
                ))
                .await?;
            if sched.rows_affected() > 0 {
                AuditLogRepository::log(
                    txn,
                    "schedules",
                    outcome.source_id,
                    "upstream_worker_merged",
                    Some(serde_json::json!({ "owner_id": outcome.source_id })),
                    Some(serde_json::json!({
                        "owner_id": outcome.target_id,
                        "rows_rewritten": sched.rows_affected(),
                    })),
                    &ctx,
                )
                .await?;
            }
            crate::absences::apply_after_merge(txn, outcome.target_id).await?;
            Ok(true)
        })
    })
    .await
}

/// `POST /api/upstream/person-merged` — receive a merge notification from
/// `person-service`, propagate it to PAS-owned `person_id` columns.
#[utoipa::path(
    post,
    path = "/api/upstream/person-merged",
    tag = "Upstream",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<MergeAck>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn person_merged_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    raw: axum::body::Bytes,
) -> HandlerResult {
    // 1. Verify signature (config-gated). PERSON_SERVICE_WEBHOOK_SECRET
    //    must be set; otherwise every call refuses.
    let secret = match crate::config::env::secret("PERSON_SERVICE_WEBHOOK_SECRET") {
        Ok(Some(s)) => s,
        Ok(None) => {
            return error_to_response(Error::upstream(
                "PERSON_SERVICE_WEBHOOK_SECRET unset; refusing inbound webhook",
            ));
        }
        Err(e) => return error_to_response(e),
    };
    let sig = headers
        .get(SIG_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if let Err(e) = verify_hmac(secret.as_bytes(), &raw, sig) {
        return crate::api::problem(StatusCode::UNAUTHORIZED, "unsigned_webhook", e.to_string())
            .into_response();
    }

    // 2. Parse body.
    let body: MergeWebhookBody = match serde_json::from_slice(&raw) {
        Ok(b) => b,
        Err(e) => {
            return error_to_response(Error::validation(format!(
                "malformed webhook body: {}",
                patient_administration_system_domain::jsonx::fault(&e)
            )));
        }
    };
    if body.source_id == body.target_id {
        return error_to_response(Error::validation("self-merge: source_id == target_id"));
    }

    let event_id = event_id_of(&body);
    // 3. Dedupe via upstream_inbox and propagate to PAS-owned rows in one transaction so a failure rolls back both.
    let audit_ctx = crate::db::repositories::audit::UserContext {
        user_id: Some("person-service".to_string()),
        user_ip: None,
        user_agent: Some(format!("upstream-webhook event={event_id}")),
    };
    let outcome = MergeOutcome {
        source_id: body.source_id,
        target_id: body.target_id,
    };
    let applied =
        match apply_person_merge(&state.db, event_id, PERSON_SERVICE, &outcome, &audit_ctx).await {
            Ok(b) => b,
            Err(e) => return error_to_response(e),
        };
    if !applied {
        // Replay — ACK 200 but skip side-effects.
        return ok_json(MergeAck::duplicate(event_id));
    }
    ok_json(MergeAck::applied(event_id, body.source_id, body.target_id))
}

/// `POST /api/upstream/worker-merged` — same shape as person-merged but
/// for `worker-service` merges.
#[utoipa::path(
    post,
    path = "/api/upstream/worker-merged",
    tag = "Upstream",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<MergeAck>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn worker_merged_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    raw: axum::body::Bytes,
) -> HandlerResult {
    let secret = match crate::config::env::secret("WORKER_SERVICE_WEBHOOK_SECRET") {
        Ok(Some(s)) => s,
        Ok(None) => {
            return error_to_response(Error::upstream(
                "WORKER_SERVICE_WEBHOOK_SECRET unset; refusing inbound webhook",
            ));
        }
        Err(e) => return error_to_response(e),
    };
    let sig = headers
        .get(SIG_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if let Err(e) = verify_hmac(secret.as_bytes(), &raw, sig) {
        return crate::api::problem(StatusCode::UNAUTHORIZED, "unsigned_webhook", e.to_string())
            .into_response();
    }
    let body: MergeWebhookBody = match serde_json::from_slice(&raw) {
        Ok(b) => b,
        Err(e) => {
            return error_to_response(Error::validation(format!(
                "malformed webhook body: {}",
                patient_administration_system_domain::jsonx::fault(&e)
            )));
        }
    };
    if body.source_id == body.target_id {
        return error_to_response(Error::validation("self-merge: source_id == target_id"));
    }
    let event_id = event_id_of(&body);
    let audit_ctx = crate::db::repositories::audit::UserContext {
        user_id: Some("worker-service".to_string()),
        user_ip: None,
        user_agent: Some(format!("upstream-webhook event={event_id}")),
    };
    let outcome = MergeOutcome {
        source_id: body.source_id,
        target_id: body.target_id,
    };
    let applied =
        match apply_worker_merge(&state.db, event_id, WORKER_SERVICE, &outcome, &audit_ctx).await {
            Ok(b) => b,
            Err(e) => return error_to_response(e),
        };
    if !applied {
        return ok_json(MergeAck::duplicate(event_id));
    }
    ok_json(MergeAck::applied(event_id, body.source_id, body.target_id))
}

/// What a merge webhook sends back: whether this event was applied, or was a repeat of one already applied.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct MergeAck {
    pub event_id: Uuid,
    pub applied: bool,
    /// `duplicate` when the event had been applied before; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The merged-away record; absent on a duplicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<Uuid>,
    /// The surviving record; absent on a duplicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<Uuid>,
}

impl MergeAck {
    fn duplicate(event_id: Uuid) -> Self {
        Self {
            event_id,
            applied: false,
            reason: Some("duplicate".into()),
            source_id: None,
            target_id: None,
        }
    }
    fn applied(event_id: Uuid, source_id: Uuid, target_id: Uuid) -> Self {
        Self {
            event_id,
            applied: true,
            reason: None,
            source_id: Some(source_id),
            target_id: Some(target_id),
        }
    }
}
