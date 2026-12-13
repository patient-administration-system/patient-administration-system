//! REST handlers for a clinician's priority on a waiting-list entry (NEW-17).

use axa::extract::{Json, Path};
use axum::{extract::State, http::HeaderMap};
use jiff::civil::Date;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, ok_json, request_audit_ctx};
use crate::clinical_priority::ClinicalPriorityService;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PriorityBody {
    /// P1a, P1b, P2, P3, P4, P5 or P6.
    pub clinical_priority: String,
    /// When a clinician looks at the priority again.
    pub review_by: Date,
    /// The clinician setting it.
    pub set_by: String,
}

/// `PUT /api/waitlist/{id}/clinical-priority`: a named clinician sets the entry's clinical priority and its
/// review date. Audited. Shown to staff only: nothing orders, offers or books by it (NFR-11).
#[utoipa::path(
    put,
    path = "/api/waitlist/{id}/clinical-priority",
    tag = "Waitlist",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = PriorityBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<PrioritySet>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn set_priority(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<PriorityBody>,
) -> HandlerResult {
    let expected =
        match crate::api::rest::concurrency::require_if_match(&headers, "waiting-list entry") {
            Ok(t) => t,
            Err(e) => return error_to_response(e),
        };
    match ClinicalPriorityService::new(state.db.clone())
        .set_if_unchanged(
            id,
            &b.clinical_priority,
            b.review_by,
            &b.set_by,
            expected,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(updated_at) => ok_json(PrioritySet {
            id,
            clinical_priority: b.clinical_priority,
            review_by: b.review_by,
            updated_at,
        }),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/clinical-priority-reviews/overdue`: entries whose priority review date has passed (clinic
/// date), the longest overdue first; paged (NFR-23).
#[utoipa::path(
    get,
    path = "/api/clinical-priority-reviews/overdue",
    tag = "Waitlist",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::clinical_priority::OverdueReview>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn overdue(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    let tz = match crate::inbound::messages::timezone() {
        Ok(tz) => tz,
        Err(e) => return error_to_response(e),
    };
    let today = state.clock.now().to_zoned_datetime(tz).date();
    match ClinicalPriorityService::new(state.db.clone())
        .overdue(today, page.rows())
        .await
    {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// What `PUT /api/waitlist/{id}/clinical-priority` sends back: the priority as set, and the entry's new version.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct PrioritySet {
    pub id: Uuid,
    pub clinical_priority: String,
    pub review_by: jiff::civil::Date,
    pub updated_at: jiff::Timestamp,
}
