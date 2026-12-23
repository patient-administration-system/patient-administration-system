//! REST handlers for the no-show probability (CAP-12). Support only, and off until people approve it.

use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, request_audit_ctx};
use crate::api::rest::handlers::{ok, ok_json};

/// `GET /api/noshow/status`: whether it is on, and if not, exactly why.
#[utoipa::path(
    get,
    path = "/api/noshow/status",
    tag = "Noshow",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::noshow::Status>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn status(State(state): State<AppState>) -> HandlerResult {
    match state.noshow.status().await {
        Ok(s) => ok_json(s),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/noshow/model-card`: what the model is, its weights and what it must never do.
#[utoipa::path(
    get,
    path = "/api/noshow/model-card",
    tag = "Noshow",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::noshow::ModelCard>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn model_card() -> HandlerResult {
    match crate::noshow::NoShowService::model_card() {
        Ok(card) => ok_json(card),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[schema(as = handlers_noshow::ReviewBody)]
pub struct ReviewBody {
    /// `fairness` or `clinical_safety`.
    #[schema(value_type = crate::noshow::ReviewKind)]
    pub kind: String,
    pub reviewer: String,
    /// `approved` or `rejected`. A rejection switches the score off at once.
    #[schema(value_type = crate::noshow::ReviewOutcome)]
    pub outcome: String,
    pub notes: String,
}

/// `POST /api/noshow/reviews`: a named person approves or rejects this model version.
#[utoipa::path(
    post,
    path = "/api/noshow/reviews",
    tag = "Noshow",
    request_body = ReviewBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::api::Nothing>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn record_review(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<ReviewBody>,
) -> HandlerResult {
    match state
        .noshow
        .record_review(
            &b.kind,
            &b.reviewer,
            &b.outcome,
            &b.notes,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok(Value::Null),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditQuery {
    pub days: Option<i64>,
    pub k: Option<i64>,
}

/// `GET /api/noshow/fairness-audit`: the model backtested on past outcomes by deprivation quintile and
/// language, small cells withheld. Evidence for the fairness review; it works while the score is off.
#[utoipa::path(
    get,
    path = "/api/noshow/fairness-audit",
    tag = "Noshow",
    params(AuditQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::noshow::FairnessAudit>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn fairness_audit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<AuditQuery>,
) -> HandlerResult {
    if let Err(e) = state
        .analytics
        .charge_query(
            "noshow-fairness-audit",
            serde_json::json!({ "days": q.days, "k": q.k }),
            &request_audit_ctx(&headers),
        )
        .await
    {
        return error_to_response(e);
    }
    match state
        .noshow
        .fairness_audit(q.days.unwrap_or(365), q.k)
        .await
    {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/appointments/{id}/noshow`: the probability, band and the factors behind it (409 while off).
#[utoipa::path(
    get,
    path = "/api/appointments/{id}/noshow",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::noshow::Shown>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn for_appointment(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match state.noshow.for_staff(id).await {
        Ok(s) => ok_json(s),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct IdsQuery {
    /// Comma-separated appointment ids, at most 500.
    pub ids: String,
}

/// The stored no-show assessments for some appointments. `active` is false while the score is switched off.
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub struct ShownAssessments {
    pub active: bool,
    pub items: Vec<crate::noshow::Shown>,
}

/// `GET /api/noshow/for-appointments?ids=a,b,c`: the stored assessments for many appointments at once, for a
/// schedule view. `{"active": false, "items": []}` while the score is off; never an error for that.
#[utoipa::path(
    get,
    path = "/api/noshow/for-appointments",
    tag = "Noshow",
    params(IdsQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<ShownAssessments>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn for_appointments(
    State(state): State<AppState>,
    Query(q): Query<IdsQuery>,
) -> HandlerResult {
    let ids = match patient_administration_system_domain::validation::uuid_list("ids", &q.ids) {
        Ok(ids) => ids,
        Err(e) => return error_to_response(crate::Error::from(e)),
    };
    match state.noshow.for_appointments(&ids).await {
        Ok((active, items)) => ok_json(ShownAssessments { active, items }),
        Err(e) => error_to_response(e),
    }
}

/// How many appointments the recalculation assessed.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Recalculated {
    pub assessed: usize,
}

/// `POST /api/noshow/recalculate`: the daily job, on demand. Idempotent within a day.
#[utoipa::path(
    post,
    path = "/api/noshow/recalculate",
    tag = "Noshow",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Recalculated>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn recalculate(State(state): State<AppState>, headers: HeaderMap) -> HandlerResult {
    match state
        .noshow
        .recalculate_all(&request_audit_ctx(&headers))
        .await
    {
        Ok(assessed) => ok_json(Recalculated { assessed }),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/noshow/priority-list`: appointments above the high threshold that nobody has dealt with yet,
/// soonest first, with the factors. Clear one by recording an outcome on its task
/// (`POST /api/staff-call-tasks/{task_id}/outcome`).
#[utoipa::path(
    get,
    path = "/api/noshow/priority-list",
    tag = "Noshow",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::noshow::CallItem>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn priority_list(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match state.noshow.priority_list(page.rows()).await {
        Ok(v) => crate::api::rest::handlers::ok_cursor_page(&page, v),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/noshow/rollout`: each clinic's stage and how long it has been recording in shadow.
#[utoipa::path(
    get,
    path = "/api/noshow/rollout",
    tag = "Noshow",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::noshow::RolloutRow>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rollout(State(state): State<AppState>) -> HandlerResult {
    match state.noshow.rollout().await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct StageBody {
    /// `shadow` or `live`.
    #[schema(value_type = crate::noshow::RolloutStage)]
    pub stage: String,
    pub changed_by: String,
    pub note: String,
}

/// `PUT /api/noshow/rollout/{service_type}`: a named person moves one clinic to live (after enough shadow
/// data) or back to shadow.
#[utoipa::path(
    put,
    path = "/api/noshow/rollout/{service_type}",
    tag = "Noshow",
    params(("service_type" = String, Path, description = "Path parameter `service_type`")),
    request_body = StageBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::api::Nothing>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn set_stage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(service_type): Path<String>,
    Json(b): Json<StageBody>,
) -> HandlerResult {
    match state
        .noshow
        .set_stage(
            &service_type,
            &b.stage,
            &b.changed_by,
            &b.note,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok(Value::Null),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/noshow/evaluation`: calibration, and before/after at each live clinic against the ones still in
/// shadow. Small cells withheld. Works while the score is off (and is empty then).
#[utoipa::path(
    get,
    path = "/api/noshow/evaluation",
    tag = "Noshow",
    params(AuditQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::noshow::Evaluation>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn evaluation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<AuditQuery>,
) -> HandlerResult {
    if let Err(e) = state
        .analytics
        .charge_query(
            "noshow-evaluation",
            serde_json::json!({ "days": q.days, "k": q.k }),
            &request_audit_ctx(&headers),
        )
        .await
    {
        return error_to_response(e);
    }
    match state.noshow.evaluation(q.days.unwrap_or(180), q.k).await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}
