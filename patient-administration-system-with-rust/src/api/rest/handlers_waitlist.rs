//! REST handlers for waitlist + RTT.

use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::api::rest::handlers::{audit_ctx, ok_json};
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::models::waitlist::Priority;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct WaitlistAddBody {
    pub person_id: Uuid,
    pub target_service: String,
    pub priority: Priority,
    #[serde(default)]
    pub referral_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListByServiceQuery {
    /// The service. Required unless `updated_since` is given.
    pub service: Option<String>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RttStartBody {
    pub person_id: Uuid,
    pub target_service: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RttReasonBody {
    pub reason: String,
}

// ─── Waitlist ──────────────────────────────────────────────────────────

/// `POST /api/waitlist`.
#[utoipa::path(
    post,
    path = "/api/waitlist",
    tag = "Waitlist",
    request_body = WaitlistAddBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::waitlist::WaitlistEntry>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn add_to_waitlist(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<WaitlistAddBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    match state
        .waitlist
        .add(
            body.referral_id,
            body.person_id,
            body.target_service,
            body.priority,
            &ctx,
        )
        .await
    {
        Ok(e) => ok_json(e),
        Err(e) => error_to_response(e),
    }
}

/// `DELETE /api/waitlist/:id`.
#[utoipa::path(
    delete,
    path = "/api/waitlist/{id}",
    tag = "Waitlist",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::waitlist::WaitlistEntry>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn remove_from_waitlist(
    State(state): State<AppState>,
    Path(entry_id): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let expected =
        match crate::api::rest::concurrency::require_if_match(&headers, "waiting-list entry") {
            Ok(t) => t,
            Err(e) => return error_to_response(e),
        };
    match state
        .waitlist
        .remove_if_unchanged(entry_id, expected, &ctx)
        .await
    {
        Ok(e) => ok_json(e),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/waitlist/:id` — one waiting-list entry. The response carries `ETag`, the version to send back
/// in `If-Match` on a remove, a book or a clinical-priority change (OFH-1).
#[utoipa::path(
    get,
    path = "/api/waitlist/{id}",
    tag = "Waitlist",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope. The `ETag` header is the entry's version", body = crate::api::ApiResponse<crate::models::waitlist::WaitlistEntry>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_waitlist_entry(
    State(state): State<AppState>,
    Path(entry_id): Path<Uuid>,
) -> HandlerResult {
    match crate::db::repositories::waitlist::WaitlistRepository::find_entry_by_id(
        &state.db, entry_id,
    )
    .await
    {
        Ok(Some(e)) => ok_json(e),
        Ok(None) => error_to_response(crate::error::Error::not_found(format!(
            "waitlist entry {entry_id}"
        ))),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/waitlist?service=cardiology`: the service's entries, longest on the list first. With
/// `updated_since` (and `updated_before`), one page of the entries changed in that window instead, of one
/// service or all, oldest change first, for an integrator that polls (TSC-6).
#[utoipa::path(
    get,
    path = "/api/waitlist",
    tag = "Waitlist",
    params(ListByServiceQuery, crate::paging::ChangedQuery, crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::waitlist::WaitlistEntry>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_waitlist(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(q): Query<ListByServiceQuery>,
    Query(changed): Query<crate::paging::ChangedQuery>,
) -> HandlerResult {
    let window = match changed.window() {
        Ok(w) => w,
        Err(e) => return error_to_response(e),
    };
    if let Some(window) = window {
        let page = match crate::paging::Page::new(&uri, 100) {
            Ok(p) => p,
            Err(e) => return error_to_response(e),
        };
        return match crate::db::repositories::waitlist::WaitlistRepository::list_changed(
            &state.db,
            q.service.as_deref(),
            window,
            page.rows(),
        )
        .await
        {
            Ok(rows) => crate::api::rest::handlers::ok_changed_page(&uri, &page, rows, |e| {
                (e.updated_at, e.id)
            }),
            Err(e) => error_to_response(e),
        };
    }
    let Some(service) = q.service else {
        return error_to_response(crate::error::Error::validation(
            "service is required, or updated_since for the entries that changed",
        ));
    };
    match state.waitlist.list_by_service(&service).await {
        Ok(rows) => ok_json(rows),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct BookFromEntryBody {
    pub slot_id: Uuid,
}

/// `POST /api/waitlist/{id}/book`: book a slot for the patient on this entry, and mark the entry
/// `booked`. A cancel or a miss later returns it to `waiting`; completing the appointment marks it
/// `treated`.
#[utoipa::path(
    post,
    path = "/api/waitlist/{id}/book",
    tag = "Waitlist",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = BookFromEntryBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::appointment::Appointment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn book_from_waitlist(
    State(state): State<AppState>,
    Path(entry_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<BookFromEntryBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let expected =
        match crate::api::rest::concurrency::require_if_match(&headers, "waiting-list entry") {
            Ok(t) => t,
            Err(e) => return error_to_response(e),
        };
    match state
        .scheduling
        .book_for_entry_if_unchanged(entry_id, body.slot_id, expected, &ctx)
        .await
    {
        Ok(a) => ok_json(a),
        Err(e) => error_to_response(e),
    }
}

// ─── RTT ───────────────────────────────────────────────────────────────

/// `GET /api/rtt?updated_since=…` (TSC-6): one page of the RTT pathways changed in a window (a start, pause,
/// resume, stop or reinstatement moves `updated_at`), oldest change first, for an integrator that polls. Read a
/// pathway's clock with `GET /api/rtt/{id}/weeks-waiting`. There is no list of all pathways.
#[utoipa::path(
    get,
    path = "/api/rtt",
    tag = "Rtt",
    params(crate::paging::ChangedQuery, crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::rtt::RTTPathway>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rtt_list_changed(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(changed): Query<crate::paging::ChangedQuery>,
) -> HandlerResult {
    let window = match changed.window() {
        Ok(Some(w)) => w,
        Ok(None) => {
            return error_to_response(crate::error::Error::validation(
                "updated_since is required: this lists the pathways that changed",
            ));
        }
        Err(e) => return error_to_response(e),
    };
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match crate::db::repositories::rtt::RttRepository::list_changed(&state.db, window, page.rows())
        .await
    {
        Ok(rows) => {
            crate::api::rest::handlers::ok_changed_page(&uri, &page, rows, |p| (p.updated_at, p.id))
        }
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/rtt/start`.
#[utoipa::path(
    post,
    path = "/api/rtt/start",
    tag = "Rtt",
    request_body = RttStartBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::rtt::RTTPathway>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rtt_start(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<RttStartBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    match state
        .rtt
        .start(body.person_id, body.target_service, &ctx)
        .await
    {
        Ok(p) => ok_json(p),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/rtt/{id}`: one pathway, its status and its version as `ETag` (OFH-12).
#[utoipa::path(
    get,
    path = "/api/rtt/{id}",
    tag = "Rtt",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::rtt::RTTPathway>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rtt_get(State(state): State<AppState>, Path(pathway_id): Path<Uuid>) -> HandlerResult {
    match state.rtt.get(pathway_id).await {
        Ok(p) => ok_json(p),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/rtt/:id/pause`. Needs `If-Match` with the pathway's `ETag` (`GET /api/rtt/{id}`): none is `428`, a stale one `412`; pausing a paused or stopped clock is `409` (OFH-12).
#[utoipa::path(
    post,
    path = "/api/rtt/{id}/pause",
    tag = "Rtt",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = RttReasonBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::rtt::RTTClockEvent>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rtt_pause(
    State(state): State<AppState>,
    Path(pathway_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<RttReasonBody>,
) -> HandlerResult {
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "RTT pathway") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    match state
        .rtt
        .pause(pathway_id, body.reason, expected, &ctx)
        .await
    {
        Ok(e) => ok_json(e),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/rtt/:id/resume`. Needs `If-Match` as for pause; only a paused clock resumes, anything else is `409` (OFH-12).
#[utoipa::path(
    post,
    path = "/api/rtt/{id}/resume",
    tag = "Rtt",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::rtt::RTTClockEvent>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rtt_resume(
    State(state): State<AppState>,
    Path(pathway_id): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "RTT pathway") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    match state.rtt.resume(pathway_id, expected, &ctx).await {
        Ok(e) => ok_json(e),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/rtt/:id/stop`. Needs `If-Match` as for pause; a stopped clock is `409` (OFH-12).
#[utoipa::path(
    post,
    path = "/api/rtt/{id}/stop",
    tag = "Rtt",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = RttReasonBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::rtt::RTTClockEvent>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rtt_stop(
    State(state): State<AppState>,
    Path(pathway_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<RttReasonBody>,
) -> HandlerResult {
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "RTT pathway") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    match state
        .rtt
        .stop(pathway_id, body.reason, expected, &ctx)
        .await
    {
        Ok(e) => ok_json(e),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/rtt/:id/weeks-waiting`.
#[utoipa::path(
    get,
    path = "/api/rtt/{id}/weeks-waiting",
    tag = "Rtt",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<WeeksWaiting>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rtt_weeks_waiting(
    State(state): State<AppState>,
    Path(pathway_id): Path<Uuid>,
) -> HandlerResult {
    match state.rtt.weeks_waiting(pathway_id).await {
        Ok(w) => ok_json(WeeksWaiting {
            pathway_id,
            weeks_waiting: w,
        }),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/rtt/:id/breaching`.
#[utoipa::path(
    get,
    path = "/api/rtt/{id}/breaching",
    tag = "Rtt",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Breaching>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rtt_is_breaching(
    State(state): State<AppState>,
    Path(pathway_id): Path<Uuid>,
) -> HandlerResult {
    match state.rtt.is_breaching(pathway_id).await {
        Ok(b) => ok_json(Breaching {
            pathway_id,
            breaching: b,
        }),
        Err(e) => error_to_response(e),
    }
}

/// What `GET /api/rtt/{id}/weeks-waiting` sends back: whole weeks on the pathway's clock.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct WeeksWaiting {
    pub pathway_id: Uuid,
    pub weeks_waiting: u32,
}

/// What `GET /api/rtt/{id}/breaching` sends back: whether the pathway is past its target.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Breaching {
    pub pathway_id: Uuid,
    pub breaching: bool,
}
