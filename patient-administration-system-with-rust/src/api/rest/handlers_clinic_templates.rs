//! REST handlers for clinic session templates, slot types and the capacity report (NEW-8).

use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use jiff::{Timestamp, civil::Date, civil::Time};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, ok_json, request_audit_ctx};
use crate::clinic_templates::report::capacity_report;
use crate::clinic_templates::{Line, TemplateService, VersionInput};

/// The template that was started.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TemplateCreated {
    pub id: Uuid,
}

/// A template version that was proposed or approved.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TemplateVersion {
    pub id: Uuid,
    pub version: i32,
}

/// A slot whose ring-fence was set or lifted.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RingFenced {
    pub slot_id: Uuid,
    pub ring_fenced: bool,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[schema(as = handlers_clinic_templates::CreateBody)]
pub struct CreateBody {
    pub schedule_id: Uuid,
    pub name: String,
    pub created_by: String,
}

/// `POST /api/session-templates`: start a template on a schedule. It makes no slots until a version is
/// proposed and approved by a second person.
#[utoipa::path(
    post,
    path = "/api/session-templates",
    tag = "Scheduling",
    request_body = CreateBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<TemplateCreated>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<CreateBody>,
) -> HandlerResult {
    match TemplateService::new(state.db.clone())
        .create(
            b.schedule_id,
            &b.name,
            &b.created_by,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(id) => ok_json(TemplateCreated { id }),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    pub schedule_id: Option<Uuid>,
}

/// `GET /api/session-templates?schedule_id=`: templates with every version and who proposed and approved it.
#[utoipa::path(
    get,
    path = "/api/session-templates",
    tag = "Scheduling",
    params(crate::paging::PageQuery, ListQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::clinic_templates::TemplateView>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(q): Query<ListQuery>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 200) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match TemplateService::new(state.db.clone())
        .list(q.schedule_id, page.rows())
        .await
    {
        Ok(v) => crate::api::rest::handlers::ok_cursor_page(&page, v),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ProposeBody {
    /// ISO weekday: 1 Monday to 7 Sunday.
    pub weekday: i16,
    /// `HH:MM` or `HH:MM:SS`, local time in `PAS_TIMEZONE`.
    #[schema(value_type = String)]
    pub start_time: Time,
    pub slot_minutes: i32,
    pub effective_from: Date,
    pub lines: Vec<Line>,
    pub proposed_by: String,
}

/// `POST /api/session-templates/{id}/versions`: propose the next version. It generates nothing until a
/// different named person approves it.
#[utoipa::path(
    post,
    path = "/api/session-templates/{id}/versions",
    tag = "Scheduling",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = ProposeBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<TemplateVersion>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn propose(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<ProposeBody>,
) -> HandlerResult {
    let input = VersionInput {
        weekday: b.weekday,
        start_time: b.start_time,
        slot_minutes: b.slot_minutes,
        effective_from: b.effective_from,
        lines: b.lines,
        proposed_by: b.proposed_by,
    };
    match TemplateService::new(state.db.clone())
        .propose(id, &input, state.clock.now(), &request_audit_ctx(&headers))
        .await
    {
        Ok(version) => ok_json(TemplateVersion { id, version }),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[schema(as = handlers_clinic_templates::ApproveBody)]
pub struct ApproveBody {
    pub approved_by: String,
}

/// `POST /api/session-templates/{id}/versions/{version}/approve`: approve a version. The approver must be
/// someone other than the proposer; once only.
#[utoipa::path(
    post,
    path = "/api/session-templates/{id}/versions/{version}/approve",
    tag = "Scheduling",
    params(
        ("id" = String, Path, description = "Path parameter `id`"),
        ("version" = String, Path, description = "Path parameter `version`"),
    ),
    request_body = ApproveBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<TemplateVersion>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn approve(
    State(state): State<AppState>,
    Path((id, version)): Path<(Uuid, i32)>,
    headers: HeaderMap,
    Json(b): Json<ApproveBody>,
) -> HandlerResult {
    match TemplateService::new(state.db.clone())
        .approve(
            id,
            version,
            &b.approved_by,
            state.clock.now(),
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok_json(TemplateVersion { id, version }),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct GenerateBody {
    pub from: Date,
    pub to: Date,
    pub generated_by: String,
}

/// `POST /api/session-templates/{id}/generate`: make the slots for each day in the range from the approved
/// version in force. Repeating it adds nothing.
#[utoipa::path(
    post,
    path = "/api/session-templates/{id}/generate",
    tag = "Scheduling",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = GenerateBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::clinic_templates::Generated>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn generate(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<GenerateBody>,
) -> HandlerResult {
    match TemplateService::new(state.db.clone())
        .generate(
            id,
            b.from,
            b.to,
            &b.generated_by,
            state.clock.now(),
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(g) => ok_json(g),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RingFenceBody {
    pub ring_fenced: bool,
    pub set_by: String,
}

/// `PUT /api/slots/{id}/ring-fence`: hold a free slot out of automatic offers (first available, rebooking,
/// IHE `$find`), or lift the hold. A person can still book it by choosing it.
/// Needs `If-Match` with the slot's version, the `ETag` of `GET /api/slots/{id}`: none is `428`, a stale one `412` (OFH-10).
#[utoipa::path(
    put,
    path = "/api/slots/{id}/ring-fence",
    tag = "Scheduling",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = RingFenceBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<RingFenced>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn ring_fence(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<RingFenceBody>,
) -> HandlerResult {
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "slot") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match TemplateService::new(state.db.clone())
        .set_ring_fence_if_unchanged(
            id,
            b.ring_fenced,
            &b.set_by,
            expected,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok_json(RingFenced {
            slot_id: id,
            ring_fenced: b.ring_fenced,
        }),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ReportQuery {
    pub service_type: String,
    /// Start of the forward window; defaults to now.
    pub from: Option<Timestamp>,
    /// End of the forward window; defaults to 28 days after `from`.
    pub to: Option<Timestamp>,
    /// How far back demand and non-attendance are measured; defaults to 84 days.
    pub lookback_days: Option<i64>,
}

/// `GET /api/capacity/report?service_type=`: slots by type in a forward window against required slots per
/// week from recent referrals and non-attendance. Plain arithmetic stated in the response, not NHS England's
/// core model.
#[utoipa::path(
    get,
    path = "/api/capacity/report",
    tag = "Scheduling",
    params(ReportQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::clinic_templates::report::CapacityReport>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn report(State(state): State<AppState>, Query(q): Query<ReportQuery>) -> HandlerResult {
    let from = q.from.unwrap_or_else(|| state.clock.now());
    let to = match q.to {
        Some(to) => to,
        None => match crate::time::plus(from, crate::time::days(28)) {
            Ok(to) => to,
            Err(e) => return error_to_response(crate::Error::from(e)),
        },
    };
    match capacity_report(
        &state.db,
        &q.service_type,
        from,
        to,
        q.lookback_days.unwrap_or(84),
    )
    .await
    {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}
