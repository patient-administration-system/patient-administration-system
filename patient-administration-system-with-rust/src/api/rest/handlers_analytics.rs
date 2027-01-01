//! REST handlers for the privacy-safe analytics feed (CAP-11).

use axa::extract::{Json, Path, Query};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::Error;
use crate::analytics::Dim;
use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, ok_json, request_audit_ctx};
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::db::repositories::audit::UserContext as RepoUserContext;

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct OutcomesQuery {
    /// Comma-separated: specialty, language, age_band, deprivation_quintile, time_of_day, outcome, notice.
    pub group_by: String,
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
    /// A larger `k` than the configured minimum; a smaller one is ignored.
    pub k: Option<i64>,
    /// `csv` for CSV; JSON otherwise.
    pub format: Option<String>,
}

/// `GET /api/analytics/appointment-outcomes`: counts of appointments by the chosen dimensions. No identifier
/// appears anywhere in it, and cells under `k` are withheld (never shown as zero).
#[utoipa::path(
    get,
    path = "/api/analytics/appointment-outcomes",
    tag = "Analytics",
    params(OutcomesQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope (`text/csv` with `format=csv`)", body = crate::api::ApiResponse<crate::analytics::Report>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn outcomes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<OutcomesQuery>,
) -> Response {
    let mut dims = Vec::new();
    for name in q
        .group_by
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match Dim::parse(name) {
            Some(d) => dims.push(d),
            None => {
                return error_to_response(Error::validation("group_by names an unknown dimension"))
                    .into_response();
            }
        }
    }
    if let Err(e) = state
        .analytics
        .charge_query(
            "appointment-outcomes",
            serde_json::json!({ "group_by": q.group_by, "from": q.from, "to": q.to, "k": q.k }),
            &request_audit_ctx(&headers),
        )
        .await
    {
        return error_to_response(e).into_response();
    }
    match state.analytics.outcomes(&dims, q.from, q.to, q.k).await {
        Ok(r) if q.format.as_deref() == Some("csv") => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/csv; charset=utf-8")],
            r.to_csv(),
        )
            .into_response(),
        Ok(r) => ok_json(r).into_response(),
        Err(e) => error_to_response(e).into_response(),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DemographicsBody {
    #[serde(default)]
    pub age_band: Option<String>,
    #[serde(default)]
    pub deprivation_quintile: Option<i16>,
    pub source: String,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RefillQuery {
    /// Comma-separated: notice_band, release_class, specialty, language, age_band, deprivation_quintile.
    pub group_by: String,
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
    pub k: Option<i64>,
    pub format: Option<String>,
}

/// `GET /api/analytics/refill-rates`: how often released slots are refilled, by notice period, early-release
/// share and the chosen splits (deprivation quintile, language, ...). Same rules as the outcomes feed: no
/// identifier, cells under `k` withheld, and nothing in it feeds back into what any patient is offered.
#[utoipa::path(
    get,
    path = "/api/analytics/refill-rates",
    tag = "Analytics",
    params(RefillQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope (`text/csv` with `format=csv`)", body = crate::api::ApiResponse<crate::analytics::RefillReport>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn refill_rates(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<RefillQuery>,
) -> Response {
    let mut dims = Vec::new();
    for name in q
        .group_by
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match crate::analytics::RefillDim::parse(name) {
            Some(d) => dims.push(d),
            None => {
                return error_to_response(Error::validation("group_by names an unknown dimension"))
                    .into_response();
            }
        }
    }
    if let Err(e) = state
        .analytics
        .charge_query(
            "refill-rates",
            serde_json::json!({ "group_by": q.group_by, "from": q.from, "to": q.to, "k": q.k }),
            &request_audit_ctx(&headers),
        )
        .await
    {
        return error_to_response(e).into_response();
    }
    match state.analytics.refill_rates(&dims, q.from, q.to, q.k).await {
        Ok(r) if q.format.as_deref() == Some("csv") => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/csv; charset=utf-8")],
            r.to_csv(),
        )
            .into_response(),
        Ok(r) => ok_json(r).into_response(),
        Err(e) => error_to_response(e).into_response(),
    }
}

/// `PUT /api/analytics/demographics/{person_id}`: an upstream job pushes the patient's coarse bands.
#[utoipa::path(
    put,
    path = "/api/analytics/demographics/{person_id}",
    tag = "Analytics",
    params(("person_id" = String, Path, description = "Path parameter `person_id`")),
    request_body = DemographicsBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::api::Nothing>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn set_demographics(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(person_id): Path<Uuid>,
    Json(b): Json<DemographicsBody>,
) -> HandlerResult {
    let uc = user_context_from_headers(&headers);
    let ctx = RepoUserContext {
        user_id: uc.user_id,
        user_ip: uc.user_ip,
        user_agent: uc.user_agent,
    };
    match state
        .analytics
        .set_demographics(
            person_id,
            b.age_band.as_deref(),
            b.deprivation_quintile,
            &b.source,
            &ctx,
        )
        .await
    {
        Ok(()) => crate::api::rest::handlers::ok(Value::Null),
        Err(e) => error_to_response(e),
    }
}

/// Distinct postcodes loaded and data lines rejected. Identical repeats count once as loaded.
/// Conflicting quintiles reject every line for that postcode.
#[derive(Debug, serde::Serialize, Deserialize, utoipa::ToSchema)]
pub struct DeprivationLoaded {
    pub loaded: u64,
    pub rejected: u64,
}

/// How many people had their bands filled.
#[derive(Debug, serde::Serialize, Deserialize, utoipa::ToSchema)]
pub struct Refreshed {
    pub updated: u64,
    pub failed: u64,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LookupQuery {
    /// Name and edition of the deprivation index and postcode data used to build the file.
    pub dataset: String,
    pub loaded_by: String,
}

/// Load the local postcode to deprivation-band lookup.
///
/// Send `postcode,quintile` or `postcode,band` lines (with an optional leading `country` column)
/// and an optional header. Bands run from 1 (most deprived) to `PAS_DEPRIVATION_BANDS` (default 5,
/// up to 20). Use 2 to 16 alphanumeric characters including a number, with optional internal
/// hyphens counted in the limit. Whitespace and case are ignored. Leading zeros and hyphens matter.
/// A conflicting code keeps its previous mapping.
#[utoipa::path(
    put,
    path = "/api/analytics/deprivation-lookup",
    tag = "Analytics",
    params(LookupQuery),
    request_body(content = String, content_type = "text/csv", description = "One postcode and deprivation band (1 to PAS_DEPRIVATION_BANDS, default 5) per line; optional country column and header"),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<DeprivationLoaded>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn load_deprivation_lookup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LookupQuery>,
    body: String,
) -> HandlerResult {
    let uc = user_context_from_headers(&headers);
    let ctx = RepoUserContext {
        user_id: uc.user_id,
        user_ip: uc.user_ip,
        user_agent: uc.user_agent,
    };
    match state
        .analytics
        .load_deprivation_lookup(&body, &q.dataset, &q.loaded_by, &ctx)
        .await
    {
        Ok((loaded, rejected)) => ok_json(DeprivationLoaded { loaded, rejected }),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RefreshQuery {
    /// People to refresh in this run (1 to 5000, default 500).
    pub limit: Option<i64>,
}

/// Refresh missing, stale or deferred equity bands from person-service.
///
/// Use a current home postcode, or an address with no stated use if there is no current home.
/// Conflicting or unmatched codes leave the quintile unknown. Only the bands and their source
/// are recorded. Successful lookups wait 90 days and failed requests retry after 48 hours.
#[utoipa::path(
    post,
    path = "/api/analytics/demographics/refresh",
    tag = "Analytics",
    params(RefreshQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Refreshed>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn refresh_demographics(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<RefreshQuery>,
) -> HandlerResult {
    let Some(people) = state.person_client.clone() else {
        return error_to_response(Error::upstream(
            "the bands come from person-service, which is not configured",
        ));
    };
    let uc = user_context_from_headers(&headers);
    let ctx = RepoUserContext {
        user_id: uc.user_id.clone(),
        user_ip: uc.user_ip.clone(),
        user_agent: uc.user_agent.clone(),
    };
    match state
        .analytics
        .refresh_demographics(people.as_ref(), q.limit.unwrap_or(500), &uc, &ctx)
        .await
    {
        Ok((updated, failed)) => ok_json(Refreshed { updated, failed }),
        Err(e) => error_to_response(e),
    }
}
