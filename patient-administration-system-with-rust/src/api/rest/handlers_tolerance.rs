//! REST handlers for tolerances: how far a measure may drift before it is amber, then red.

use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::Value;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, request_audit_ctx};
use crate::api::rest::handlers::{ok, ok_json, ok_json_page};
use crate::tolerance::{Limits, Scope};

/// `GET /api/tolerances`: every measure with its target, tolerance and limit, and whether a person changed it.
#[utoipa::path(
    get,
    path = "/api/tolerances",
    tag = "Tolerances",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::tolerance::Setting>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list(State(state): State<AppState>) -> HandlerResult {
    match state.tolerance.settings().await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct SetBody {
    pub target: f64,
    /// The drift (in the worse direction) that is still green.
    pub tolerance: f64,
    /// The drift past which it is red. Amber is between the two.
    pub escalate_beyond: f64,
    pub set_by: String,
    #[serde(default)]
    pub note: String,
    /// Set for one service only (the service type). Leave out both `service` and `ward` for the whole service.
    pub service: Option<String>,
    /// Set for one ward only (the ward code).
    pub ward: Option<String>,
}

/// `PUT /api/tolerances/{metric}`: a named person sets a measure's tiers.
#[utoipa::path(
    put,
    path = "/api/tolerances/{metric}",
    tag = "Tolerances",
    params(("metric" = String, Path, description = "Path parameter `metric`")),
    request_body = SetBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::api::Nothing>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn set(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(metric): Path<String>,
    Json(b): Json<SetBody>,
) -> HandlerResult {
    let limits = Limits {
        target: b.target,
        tolerance: b.tolerance,
        escalate_beyond: b.escalate_beyond,
    };
    let scope = match Scope::from_parts(b.service.as_deref(), b.ward.as_deref()) {
        Ok(s) => s,
        Err(e) => return error_to_response(e),
    };
    match state
        .tolerance
        .set(
            &metric,
            &scope,
            limits,
            &b.set_by,
            &b.note,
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
pub struct ScopeQuery {
    pub service: Option<String>,
    pub ward: Option<String>,
}

/// `DELETE /api/tolerances/{metric}?service=&ward=`: take away what was set. The whole service goes back to
/// the built-in default; a service or ward goes back to the whole service's limits.
#[utoipa::path(
    delete,
    path = "/api/tolerances/{metric}",
    tag = "Tolerances",
    params(("metric" = String, Path, description = "Path parameter `metric`"), ScopeQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::api::Nothing>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn reset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(metric): Path<String>,
    Query(q): Query<ScopeQuery>,
) -> HandlerResult {
    let scope = match Scope::from_parts(q.service.as_deref(), q.ward.as_deref()) {
        Ok(s) => s,
        Err(e) => return error_to_response(e),
    };
    match state
        .tolerance
        .reset(&metric, &scope, &request_audit_ctx(&headers))
        .await
    {
        Ok(()) => ok(Value::Null),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StatusQuery {
    pub days: Option<i64>,
    /// How many readings to return in each of `by_service` and `by_ward` (1 to 500, default 500). A list that is
    /// cut keeps its worst readings, and `meta.truncated` says so; `readings` and `overall` are never cut.
    /// Rows to return, 1 to 500.
    #[param(value_type = Option<i64>)]
    pub limit: Option<String>,
}

/// `GET /api/tolerances/status?days=30&limit=`: each measure's value and its tier, and the worst tier overall.
/// Paged (NFR-23).
#[utoipa::path(
    get,
    path = "/api/tolerances/status",
    tag = "Tolerances",
    params(StatusQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::tolerance::Status>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn status(State(state): State<AppState>, Query(q): Query<StatusQuery>) -> HandlerResult {
    let limit = match crate::paging::limit(q.limit.as_deref(), crate::paging::MAX_LIMIT) {
        Ok(n) => n,
        Err(e) => return error_to_response(e),
    };
    match state.tolerance.status(q.days.unwrap_or(30)).await {
        Ok(v) => {
            let (status, meta) = crate::tolerance::page(v, limit);
            ok_json_page(status, meta)
        }
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/tolerances/evaluate?days=30`: check every measure now. A red one opens an alert (once) and a
/// recovered one closes its alert. The server also does this on a timer (`PAS_TOLERANCE_CHECK_MINUTES`).
#[utoipa::path(
    post,
    path = "/api/tolerances/evaluate",
    tag = "Tolerances",
    params(StatusQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::tolerance::Evaluation>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn evaluate(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<StatusQuery>,
) -> HandlerResult {
    let ctx = request_audit_ctx(&headers);
    match state.tolerance.evaluate(q.days.unwrap_or(30), &ctx).await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AlertsQuery {
    /// `true` for the alerts still open; the default is all of them.
    pub open: Option<bool>,
}

/// `GET /api/tolerance-alerts?open=true&limit=`: alerts, newest first. Paged (NFR-23).
#[utoipa::path(
    get,
    path = "/api/tolerance-alerts",
    tag = "Tolerance alerts",
    params(crate::paging::PageQuery, AlertsQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::tolerance::Alert>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn alerts(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(q): Query<AlertsQuery>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 200) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    let asked = page.rows();
    match state.tolerance.alerts(q.open.unwrap_or(false), asked).await {
        Ok(v) => crate::api::rest::handlers::ok_cursor_page(&page, v),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct AckBody {
    pub acknowledged_by: String,
    #[serde(default)]
    pub note: String,
}

/// `POST /api/tolerance-alerts/{id}/acknowledge`: a named person says they are on it.
#[utoipa::path(
    post,
    path = "/api/tolerance-alerts/{id}/acknowledge",
    tag = "Tolerance alerts",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = AckBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::api::Nothing>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn acknowledge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(b): Json<AckBody>,
) -> HandlerResult {
    match state
        .tolerance
        .acknowledge(
            id,
            &b.acknowledged_by,
            &b.note,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok(Value::Null),
        Err(e) => error_to_response(e),
    }
}
