//! REST handlers for referrals (CORE-1).

use crate::api::rest::extract::OptionalJson;
use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use jiff::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::ok_json;
use crate::api::rest::handlers::{HandlerResult, error_to_response, request_audit_ctx};
use crate::models::waitlist::Priority;
use crate::referrals::{Created, NewReferral};

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[schema(as = handlers_referrals::CreateBody)]
pub struct CreateBody {
    pub person_id: Uuid,
    /// `gp`, `e-rs`, `internal` or `epr`.
    pub source: String,
    /// The sender's own reference, for example an e-RS UBRN or an EPR's referral id. Required for `e-rs` and
    /// `epr`; unique per source, so sending the same one again returns the first referral.
    #[serde(default)]
    pub external_ref: Option<String>,
    pub target_service: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub referring_worker_id: Option<Uuid>,
    #[serde(default, deserialize_with = "crate::entry_time::optional")]
    pub received_at: Option<Timestamp>,
}

/// `POST /api/referrals`: receive a referral. The same `(source, external_ref)` twice is one referral
/// (`duplicate: true`).
#[utoipa::path(
    post,
    path = "/api/referrals",
    tag = "Referrals",
    request_body = CreateBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::referrals::Created>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<CreateBody>,
) -> HandlerResult {
    match state
        .referrals
        .create(
            NewReferral {
                person_id: b.person_id,
                source: b.source,
                external_ref: b.external_ref,
                target_service: b.target_service,
                reason: b.reason,
                referring_worker_id: b.referring_worker_id,
                received_at: b.received_at,
            },
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok((referral, duplicate)) => ok_json(Created {
            referral,
            duplicate,
        }),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    pub status: Option<String>,
    pub service: Option<String>,
}

/// `GET /api/referrals?status=&service=`: oldest first. With `updated_since` (and `updated_before`), the
/// referrals changed in that window, oldest change first, for an integrator that polls (TSC-6).
#[utoipa::path(
    get,
    path = "/api/referrals",
    tag = "Referrals",
    params(crate::paging::PageQuery, ListQuery, crate::paging::ChangedQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::referrals::Referral>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(q): Query<ListQuery>,
    Query(changed): Query<crate::paging::ChangedQuery>,
) -> HandlerResult {
    let window = match changed.window() {
        Ok(w) => w,
        Err(e) => return error_to_response(e),
    };
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match state
        .referrals
        .list_changed(
            q.status.as_deref(),
            q.service.as_deref(),
            window,
            page.rows(),
        )
        .await
    {
        Ok(v) if window.is_some() => {
            crate::api::rest::handlers::ok_changed_page(&uri, &page, v, |r| (r.updated_at, r.id))
        }
        Ok(v) => crate::api::rest::handlers::ok_cursor_page(&page, v),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/referrals/{id}`.
#[utoipa::path(
    get,
    path = "/api/referrals/{id}",
    tag = "Referrals",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::referrals::Referral>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match state.referrals.get(id).await {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/referrals/{id}/book-first-available`: book the earliest free slot of the target service and
/// link the appointment. With none free, 409 and the referral stays open.
#[utoipa::path(
    post,
    path = "/api/referrals/{id}/book-first-available",
    tag = "Referrals",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::referrals::Booked>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn book_first_available(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> HandlerResult {
    match state
        .referrals
        .book_first_available(id, &request_audit_ctx(&headers))
        .await
    {
        Ok(b) => ok_json(b),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
pub struct WaitlistBody {
    #[serde(default)]
    pub priority: Option<Priority>,
}

/// `POST /api/referrals/{id}/waitlist`: put the patient on the waiting list for the service.
#[utoipa::path(
    post,
    path = "/api/referrals/{id}/waitlist",
    tag = "Referrals",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = WaitlistBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::referrals::Referral>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn waitlist(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    OptionalJson(body): OptionalJson<WaitlistBody>,
) -> HandlerResult {
    let p = body.and_then(|b| b.priority).unwrap_or(Priority::Routine);
    match state
        .referrals
        .waitlist(id, p, &request_audit_ctx(&headers))
        .await
    {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[schema(as = handlers_referrals::CloseBody)]
pub struct CloseBody {
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /api/referrals/{id}/close`.
/// Needs `If-Match` with the referral's version, the `ETag` of `GET /api/referrals/{id}`: none is `428`, a stale one `412` (OFH-11).
#[utoipa::path(
    post,
    path = "/api/referrals/{id}/close",
    tag = "Referrals",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = CloseBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::referrals::Referral>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn close(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    OptionalJson(body): OptionalJson<CloseBody>,
) -> HandlerResult {
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "referral") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    let reason = body.and_then(|b| b.reason);
    match state
        .referrals
        .close_if_unchanged(
            id,
            reason.as_deref(),
            expected,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[schema(as = handlers_referrals::TriageBody)]
pub struct TriageBody {
    /// `returned_with_advice` or `redirected`.
    #[schema(value_type = crate::referrals::TriageOutcome)]
    pub outcome: String,
    /// The named person (a consultant or their delegate) who triaged it.
    pub triaged_by: String,
    /// For a redirect: the service the patient goes to.
    #[serde(default)]
    pub redirect_to_service: Option<String>,
}

/// `POST /api/referrals/{id}/triage`: a consultant returns the referral with advice or redirects it to
/// another service (a redirect creates the new referral). Only a referral just received can be triaged.
/// Needs `If-Match` with the referral's version, the `ETag` of `GET /api/referrals/{id}`: none is `428`, a stale one `412` (OFH-11).
#[utoipa::path(
    post,
    path = "/api/referrals/{id}/triage",
    tag = "Referrals",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = TriageBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::referrals::Referral>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn triage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(b): Json<TriageBody>,
) -> HandlerResult {
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "referral") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match state
        .referrals
        .triage_if_unchanged(
            id,
            &b.outcome,
            &b.triaged_by,
            b.redirect_to_service.as_deref(),
            expected,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}
