//! REST handlers for follow-up target dates and the delayed-follow-up report (NEW-15).

use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use jiff::civil::Date;
use serde::Deserialize;
use uuid::Uuid;

use crate::analytics::AnalyticsService;
use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, ok_json, request_audit_ctx};
use crate::follow_up_delay::FollowUpDelayService;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct TargetBody {
    pub target_date: Date,
    /// The person setting the target.
    pub set_by: String,
}

/// `PUT /api/waitlist/{id}/follow-up-target`: the date by which a waiting or booked entry's follow-up is
/// due. A named person is required; the change is audited.
/// Needs `If-Match` with the waiting-list entry's version, the `ETag` of `GET /api/waitlist/{id}`: none is `428`, a stale one `412` (OFH-10).
#[utoipa::path(
    put,
    path = "/api/waitlist/{id}/follow-up-target",
    tag = "Waitlist",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = TargetBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<FollowUpTargetSet>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn set_target(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<TargetBody>,
) -> HandlerResult {
    let svc = FollowUpDelayService::new(state.db.clone());
    let expected =
        match crate::api::rest::concurrency::require_if_match(&headers, "waiting-list entry") {
            Ok(t) => t,
            Err(e) => return error_to_response(e),
        };
    match svc
        .set_target_if_unchanged(
            id,
            b.target_date,
            &b.set_by,
            expected,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok_json(FollowUpTargetSet {
            id,
            follow_up_target: b.target_date,
        }),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DelayQuery {
    /// The smallest cell shown; a caller may raise it above the configured minimum, never lower it.
    pub k: Option<i64>,
}

/// `GET /api/reports/follow-up-delay`: follow-up entries past their target, booked and not booked, banded
/// by how far past (DSCN 2020/18), as of the clinic's date. No identifiers; small cells withheld.
#[utoipa::path(
    get,
    path = "/api/reports/follow-up-delay",
    tag = "Reports",
    params(DelayQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::follow_up_delay::DelayReport>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn delay_report(
    State(state): State<AppState>,
    Query(q): Query<DelayQuery>,
) -> HandlerResult {
    let min_k = match AnalyticsService::minimum_k() {
        Ok(k) => k,
        Err(e) => return error_to_response(e),
    };
    let k = q.k.unwrap_or(0).max(min_k);
    let tz = match crate::inbound::messages::timezone() {
        Ok(tz) => tz,
        Err(e) => return error_to_response(e),
    };
    let today = state.clock.now().to_zoned_datetime(tz).date();
    match FollowUpDelayService::new(state.db.clone())
        .report(today, k)
        .await
    {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}

/// What `PUT /api/waitlist/{id}/follow-up-target` sends back: the entry and its follow-up target date.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct FollowUpTargetSet {
    pub id: Uuid,
    pub follow_up_target: jiff::civil::Date,
}
