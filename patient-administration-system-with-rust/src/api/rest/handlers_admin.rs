//! REST handlers for operational admin: outbox diagnostics + DLQ.

use crate::db::sql::Transact;
use axa::extract::Path;
use axum::{extract::State, http::HeaderMap};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::api::rest::handlers::{audit_ctx, ok_json};
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::db::repositories::audit::AuditLogRepository;
use crate::db::repositories::outbox::{DeadLetterRepository, OutboxRepository};

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LimitQuery {
    pub limit: Option<i64>,
}

/// What replaying a dead letter made.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Replayed {
    pub dead_letter_id: Uuid,
    pub new_outbox_id: Uuid,
}

/// `GET /api/admin/outbox/unpublished?limit=N`.
#[utoipa::path(
    get,
    path = "/api/admin/outbox/unpublished",
    tag = "Admin",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::db::entities::outbox_event::Model>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_unpublished_outbox(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 50) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    let fetch = page.rows();
    match OutboxRepository::fetch_unpublished(&state.db, fetch).await {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/admin/outbox/dead-letters?limit=N`.
#[utoipa::path(
    get,
    path = "/api/admin/outbox/dead-letters",
    tag = "Admin",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::db::entities::outbox_dead_letter::Model>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_dead_letters(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 50) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    let fetch = page.rows();
    match DeadLetterRepository::list(&state.db, fetch).await {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/admin/outbox/dead-letters/:id/replay` — re-inserts the
/// dead-letter row into `outbox_events` (retry_count=0) and deletes the
/// DLQ row, atomically. Returns the new outbox row id.
#[utoipa::path(
    post,
    path = "/api/admin/outbox/dead-letters/{id}/replay",
    tag = "Admin",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Replayed>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn replay_dead_letter(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let dl_id = id;
    let result = state
        .db
        .in_txn::<_, Uuid>(|txn| {
            let ctx = ctx.clone();
            Box::pin(async move {
                let new_id = DeadLetterRepository::replay(txn, dl_id).await?;
                AuditLogRepository::log(
                    txn,
                    "outbox_dead_letter",
                    dl_id,
                    "replay",
                    None,
                    Some(serde_json::json!({ "new_outbox_id": new_id })),
                    &ctx,
                )
                .await?;
                Ok(new_id)
            })
        })
        .await;
    match result {
        Ok(new_id) => ok_json(Replayed {
            dead_letter_id: dl_id,
            new_outbox_id: new_id,
        }),
        Err(e) => error_to_response(e),
    }
}

/// What skipping a dead letter released.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Skipped {
    pub dead_letter_id: Uuid,
    pub event_type: String,
    pub original_id: Uuid,
}

/// `POST /api/admin/outbox/dead-letters/{id}/skip`: give up on a dead letter without delivering it, so the
/// later events of its record, which wait behind it, are delivered (NFR-32). Recorded in the audit log with
/// who did it. Use replay when the event should still be sent.
#[utoipa::path(
    post,
    path = "/api/admin/outbox/dead-letters/{id}/skip",
    tag = "Admin",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Skipped>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn skip_dead_letter(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let result = state
        .db
        .in_txn::<_, (String, Uuid)>(|txn| {
            let ctx = ctx.clone();
            Box::pin(async move {
                let (event_type, original_id) = DeadLetterRepository::skip(txn, id).await?;
                AuditLogRepository::log(
                    txn,
                    "outbox_dead_letter",
                    id,
                    "skip",
                    None,
                    Some(
                        serde_json::json!({ "event_type": event_type, "original_id": original_id }),
                    ),
                    &ctx,
                )
                .await?;
                Ok((event_type, original_id))
            })
        })
        .await;
    match result {
        Ok((event_type, original_id)) => ok_json(Skipped {
            dead_letter_id: id,
            event_type,
            original_id,
        }),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/admin/jobs`: when each background job last ran, how it ended, when it last succeeded, its runs and
/// failures, and whether it is stale (OEMR-5). No error text. Administrators only.
#[utoipa::path(
    get,
    path = "/api/admin/jobs",
    tag = "Admin",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::jobs::JobStatus>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn jobs(State(state): State<AppState>) -> HandlerResult {
    match crate::jobs::statuses(&state.db).await {
        Ok(rows) => ok_json(rows),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/admin/metrics`: counters and gauges in the Prometheus text format (QUAL-16): requests by status
/// class, background job runs and when each last finished, outbox events waiting and dead-lettered, and open
/// staff call tasks. No identifiers. Administrators only. When the database cannot be read the answer is still
/// `200`: `pas_database_up` is `0` and the gauges read from the database are absent.
#[utoipa::path(
    get,
    path = "/api/admin/metrics",
    tag = "Admin",
    responses(
        (status = 200, description = "Prometheus text format (`text/plain`)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn metrics(State(state): State<AppState>) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        axum::http::StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        crate::metrics::render(&state.db).await,
    )
        .into_response()
}

/// Whether outgoing messages to patients are paused, and if so since when, by whom and why (FR-248).
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct MessagingPauseState {
    pub paused: bool,
    #[schema(value_type = Option<String>, format = DateTime)]
    pub paused_at: Option<jiff::Timestamp>,
    pub paused_by: Option<String>,
    pub reason: Option<String>,
}

impl From<Option<crate::communication::pause::Pause>> for MessagingPauseState {
    fn from(p: Option<crate::communication::pause::Pause>) -> Self {
        match p {
            None => Self {
                paused: false,
                paused_at: None,
                paused_by: None,
                reason: None,
            },
            Some(p) => Self {
                paused: true,
                paused_at: Some(p.paused_at),
                paused_by: Some(p.paused_by),
                reason: Some(p.reason),
            },
        }
    }
}

/// Why messages are being paused.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct MessagingPauseRequest {
    /// What happened, in a sentence (1 to 500 characters). It is kept in the audit log.
    pub reason: String,
}

/// The audit log's id for the one messaging pause: there is only ever one, so it has no id of its own.
const MESSAGING_PAUSE_ID: Uuid = Uuid::nil();

/// `GET /api/admin/messaging/pause`: whether outgoing messages are paused (FR-248). Administrators only.
#[utoipa::path(
    get,
    path = "/api/admin/messaging/pause",
    tag = "Admin",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<MessagingPauseState>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn messaging_pause_state(State(state): State<AppState>) -> HandlerResult {
    match crate::communication::pause::current(&state.db).await {
        Ok(p) => ok_json(MessagingPauseState::from(p)),
        Err(e) => error_to_response(e),
    }
}

/// `PUT /api/admin/messaging/pause`: stop every outgoing message to patients at once (FR-248): reminders, the
/// reminder ladder, waiting-list offers, and a message a member of staff sends by hand, on every channel but
/// print. It takes effect on every server at the next send, with no restart. Pausing while paused changes
/// nothing and returns the pause already in force. Administrators only; audited.
#[utoipa::path(
    put,
    path = "/api/admin/messaging/pause",
    tag = "Admin",
    request_body = MessagingPauseRequest,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<MessagingPauseState>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn pause_messaging(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<MessagingPauseRequest>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let result = state
        .db
        .in_txn::<_, crate::communication::pause::Pause>(|txn| {
            let ctx = ctx.clone();
            Box::pin(async move {
                // RCA-DECL-1: a caller with no identity is refused by `pause`, which needs a name.
                let by = ctx.user_id.clone().unwrap_or(String::new());
                let (pause, started) =
                    crate::communication::pause::pause(txn, &by, &body.reason).await?;
                if started {
                    AuditLogRepository::log(
                        txn,
                        "messaging_pause",
                        MESSAGING_PAUSE_ID,
                        "pause",
                        None,
                        Some(serde_json::json!({ "reason": pause.reason })),
                        &ctx,
                    )
                    .await?;
                }
                Ok(pause)
            })
        })
        .await;
    match result {
        Ok(p) => {
            tracing::warn!(target: "pas::message", paused_by = %p.paused_by, "outgoing messages are paused");
            ok_json(MessagingPauseState::from(Some(p)))
        }
        Err(e) => error_to_response(e),
    }
}

/// `DELETE /api/admin/messaging/pause`: let messages go out again (FR-248). Reminders and ladder steps that
/// came due during the pause are sent on the next pass of their jobs; nothing sent by hand is retried.
/// Administrators only; audited.
#[utoipa::path(
    delete,
    path = "/api/admin/messaging/pause",
    tag = "Admin",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<MessagingPauseState>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn resume_messaging(State(state): State<AppState>, headers: HeaderMap) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let result = state
        .db
        .in_txn::<_, ()>(|txn| {
            let ctx = ctx.clone();
            Box::pin(async move {
                if let Some(was) = crate::communication::pause::resume(txn).await? {
                    AuditLogRepository::log(
                        txn,
                        "messaging_pause",
                        MESSAGING_PAUSE_ID,
                        "resume",
                        Some(serde_json::json!({
                            "paused_at": was.paused_at.to_string(),
                            "paused_by": was.paused_by,
                            "reason": was.reason,
                        })),
                        None,
                        &ctx,
                    )
                    .await?;
                }
                Ok(())
            })
        })
        .await;
    match result {
        Ok(()) => {
            tracing::warn!(target: "pas::message", "outgoing messages are resumed");
            ok_json(MessagingPauseState::from(None))
        }
        Err(e) => error_to_response(e),
    }
}
