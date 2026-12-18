//! REST handlers for record holds and retention dispositions (OFH-3, FR-254). Administrators only.

use axa::extract::{Json, Path};
use axum::{extract::State, http::HeaderMap};
use jiff::civil::Date;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{
    HandlerResult, error_to_response, ok_cursor_page, ok_json, request_audit_ctx,
};
use crate::retention::{self, Decision, Disposition, NewDisposition, RecordClass, RecordHold};

/// Why a hold is placed or released.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct HoldReason {
    /// 1 to 500 characters.
    pub reason: String,
}

/// A decision to keep or dispose of one class of a patient's records.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DispositionBody {
    pub record_class: RecordClass,
    pub decision: Decision,
    /// The decision covers records up to and including this date; not in the future.
    #[schema(value_type = String, format = Date)]
    pub cutoff: Date,
    /// 1 to 500 characters.
    pub reason: String,
}

/// `POST /api/patients/{id}/record-holds`: place a hold, so the patient's records are not disposed of. The signed-in
/// person is recorded as placing it. A patient may have several. Audited.
#[utoipa::path(
    post,
    path = "/api/patients/{id}/record-holds",
    tag = "Retention",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = HoldReason,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<RecordHold>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn place_hold(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<HoldReason>,
) -> HandlerResult {
    let ctx = request_audit_ctx(&headers);
    match retention::place(&state.db, id, &b.reason, state.clock.now(), &ctx).await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/patients/{id}/record-holds`: the patient's holds, live ones first, released ones included. Paged.
#[utoipa::path(
    get,
    path = "/api/patients/{id}/record-holds",
    tag = "Retention",
    params(crate::paging::PageQuery, ("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<RecordHold>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_holds(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Path(id): Path<Uuid>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match retention::holds_of(&state.db, id, page.rows()).await {
        Ok(rows) => ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/record-holds`: every live hold, oldest first, for review. Paged.
#[utoipa::path(
    get,
    path = "/api/record-holds",
    tag = "Retention",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<RecordHold>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn live_holds(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match retention::live_holds(&state.db, page.rows()).await {
        Ok(rows) => ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/record-holds/{id}/release`: release one hold, with a reason. The patient's other holds stay. A hold that is
/// already released is a `404`. Audited.
#[utoipa::path(
    post,
    path = "/api/record-holds/{id}/release",
    tag = "Retention",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = HoldReason,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<RecordHold>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn release_hold(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<HoldReason>,
) -> HandlerResult {
    let ctx = request_audit_ctx(&headers);
    match retention::release(&state.db, id, &b.reason, state.clock.now(), &ctx).await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/patients/{id}/retention-dispositions`: record a decision to keep or dispose of one class of the patient's
/// records. It deletes nothing. `dispose` is a `409` while the patient has a live hold. A decision is never edited: record
/// another. Audited.
#[utoipa::path(
    post,
    path = "/api/patients/{id}/retention-dispositions",
    tag = "Retention",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = DispositionBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Disposition>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn decide(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<DispositionBody>,
) -> HandlerResult {
    let ctx = request_audit_ctx(&headers);
    let new = NewDisposition {
        record_class: b.record_class,
        decision: b.decision,
        cutoff: b.cutoff,
        reason: b.reason,
    };
    match retention::decide(&state.db, id, &new, state.clock.now(), &ctx).await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/patients/{id}/retention-dispositions`: the patient's decisions, newest first. Paged.
#[utoipa::path(
    get,
    path = "/api/patients/{id}/retention-dispositions",
    tag = "Retention",
    params(crate::paging::PageQuery, ("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<Disposition>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_dispositions(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Path(id): Path<Uuid>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match retention::dispositions_of(&state.db, id, page.rows()).await {
        Ok(rows) => ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/retention-dispositions/cleared`: what may be disposed of now: each patient and class whose latest decision is
/// `dispose`, leaving out every patient with a live hold. Paged.
#[utoipa::path(
    get,
    path = "/api/retention-dispositions/cleared",
    tag = "Retention",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<Disposition>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn cleared(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match retention::cleared(&state.db, page.rows()).await {
        Ok(rows) => ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}
