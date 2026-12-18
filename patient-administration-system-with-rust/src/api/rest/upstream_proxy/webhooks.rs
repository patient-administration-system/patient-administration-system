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

pub(super) const EVENT_ID_HEADER: &str = "x-upstream-event-id";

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
    let mut out = Vec::with_capacity(s.len() / 2);
    let (pairs, _) = s.as_bytes().as_chunks::<2>();
    for &[hi, lo] in pairs {
        let hi = u8::try_from(char::from(hi).to_digit(16)?).ok()?;
        let lo = u8::try_from(char::from(lo).to_digit(16)?).ok()?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

/// The event id the sender put in its header. An absent header means the id derived from the body is used; a
/// header that is present and not an id is refused, never replaced by the derived one (RCA-IN-3, RCA-IN-5).
fn event_id_header(headers: &HeaderMap, derived: Uuid) -> Result<Uuid, Error> {
    let Some(value) = headers.get(EVENT_ID_HEADER) else {
        return Ok(derived);
    };
    value
        .to_str()
        .ok()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| Error::validation(format!("{EVENT_ID_HEADER} is not an id")))
}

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
            let stamped = updated_at_tables(txn).await?;
            let touch = |table: &str| touch(&stamped, table);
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

            // NFR-15: preserve STOP opt-outs conservatively across merges (`subject = 'person:<uuid>'`).
            let src_subj = format!("person:{src}");
            let dst_subj = format!("person:{dst}");
            txn.run(crate::db::sql::Stmt::new(
                "UPDATE message_optouts t SET resumed_at = NULL \
                 WHERE t.subject = $1 AND t.resumed_at IS NOT NULL \
                   AND EXISTS (SELECT 1 FROM message_optouts s WHERE s.subject = $2 AND s.channel = t.channel AND s.resumed_at IS NULL)",
                [dst_subj.clone().into(), src_subj.clone().into()],
            ))
            .await?;
            txn.run(crate::db::sql::Stmt::new(
                "DELETE FROM message_optouts s WHERE s.subject = $2 \
                 AND EXISTS (SELECT 1 FROM message_optouts t WHERE t.subject = $1 AND t.channel = s.channel)",
                [dst_subj.clone().into(), src_subj.clone().into()],
            ))
            .await?;
            let r = txn
                .run(crate::db::sql::Stmt::new(
                    "UPDATE message_optouts SET subject = $1 WHERE subject = $2",
                    [dst_subj.into(), src_subj.into()],
                ))
                .await?;
            audit_merge_rows(txn, "message_optouts", src, dst, r.rows_affected(), &ctx).await?;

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
            ] {
                let sql = crate::db::sql::Stmt::new(
                    format!(
                        "UPDATE {table} SET {column} = $1{} WHERE {column} = $2",
                        touch(&stamped, table)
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
    let secret = match crate::config::env::text("PERSON_SERVICE_WEBHOOK_SECRET") {
        Some(s) => s,
        None => {
            return error_to_response(Error::upstream(
                "PERSON_SERVICE_WEBHOOK_SECRET unset; refusing inbound webhook",
            ));
        }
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
            return error_to_response(Error::validation(format!("malformed webhook body: {e}")));
        }
    };
    if body.source_id == body.target_id {
        return error_to_response(Error::validation("self-merge: source_id == target_id"));
    }

    // 3. Dedupe via upstream_inbox.
    let event_id = body.event_id.unwrap_or_else(|| {
        // Best-effort: when no event_id header / body field is supplied,
        // synthesize a deterministic id from the merge pair so a retry
        // with the same payload is still treated as a duplicate.
        Uuid::new_v5(
            &Uuid::NAMESPACE_OID,
            format!("{}|{}", body.source_id, body.target_id).as_bytes(),
        )
    });
    let event_id = match event_id_header(&headers, event_id) {
        Ok(id) => id,
        Err(e) => return error_to_response(e),
    };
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
        match apply_person_merge(&state.db, event_id, "person_service", &outcome, &audit_ctx).await
        {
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
    let secret = match crate::config::env::text("WORKER_SERVICE_WEBHOOK_SECRET") {
        Some(s) => s,
        None => {
            return error_to_response(Error::upstream(
                "WORKER_SERVICE_WEBHOOK_SECRET unset; refusing inbound webhook",
            ));
        }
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
            return error_to_response(Error::validation(format!("malformed webhook body: {e}")));
        }
    };
    if body.source_id == body.target_id {
        return error_to_response(Error::validation("self-merge: source_id == target_id"));
    }
    let event_id = body.event_id.unwrap_or_else(|| {
        Uuid::new_v5(
            &Uuid::NAMESPACE_OID,
            format!("{}|{}", body.source_id, body.target_id).as_bytes(),
        )
    });
    let event_id = match event_id_header(&headers, event_id) {
        Ok(id) => id,
        Err(e) => return error_to_response(e),
    };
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
        match apply_worker_merge(&state.db, event_id, "worker_service", &outcome, &audit_ctx).await
        {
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
