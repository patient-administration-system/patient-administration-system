//! REST handlers for reasonable adjustments (NEW-6).

use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use jiff::civil::Date;
use serde::Deserialize;
use uuid::Uuid;

use crate::adjustments::{AdjustmentService, CATALOGUE, NewAdjustment};
use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, ok_json, request_audit_ctx};

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RecordBody {
    /// A code from `GET /api/reasonable-adjustments/codes`.
    pub code: String,
    /// A short note (at most 200 characters); no more than staff need to make the adjustment.
    pub note: Option<String>,
    /// When a person should look at the adjustment again.
    pub review_by: Option<Date>,
    pub recorded_by: String,
}

/// `POST /api/patients/{id}/reasonable-adjustments`: a named person records an adjustment. Audited. The
/// answer carries the adjustment as a FHIR `Flag`.
#[utoipa::path(
    post,
    path = "/api/patients/{id}/reasonable-adjustments",
    tag = "Patients",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = RecordBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::adjustments::Adjustment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn record(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<RecordBody>,
) -> HandlerResult {
    match AdjustmentService::new(state.db.clone())
        .record(
            id,
            &NewAdjustment {
                code: &b.code,
                note: b.note.as_deref(),
                review_by: b.review_by,
                recorded_by: &b.recorded_by,
            },
            state.clock.now(),
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(a) => ok_json(a),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Include ended adjustments (default false: what staff need to act on).
    pub include_ended: Option<bool>,
}

/// `GET /api/patients/{id}/reasonable-adjustments`: the patient's live adjustments (and ended ones on
/// request), each with its FHIR `Flag`; what the staff booking view shows. Paged (NFR-23).
#[utoipa::path(
    get,
    path = "/api/patients/{id}/reasonable-adjustments",
    tag = "Patients",
    params(crate::paging::PageQuery, ("id" = String, Path, description = "Path parameter `id`"), ListQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::adjustments::Adjustment>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Path(id): Path<Uuid>,
    Query(q): Query<ListQuery>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match AdjustmentService::new(state.db.clone())
        .for_patient(id, q.include_ended.unwrap_or(false), page.rows())
        .await
    {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/reasonable-adjustments/codes`: the catalogue of codes, with category and display text.
#[utoipa::path(
    get,
    path = "/api/reasonable-adjustments/codes",
    tag = "Patients",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<AdjustmentCodes>),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn codes() -> HandlerResult {
    ok_json(AdjustmentCodes {
        system: crate::adjustments::CODE_SYSTEM.to_string(),
        codes: CATALOGUE
            .iter()
            .map(|(category, code, display)| Adjustment {
                code: (*code).to_string(),
                category: (*category).to_string(),
                display: (*display).to_string(),
            })
            .collect(),
    })
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct IdsQuery {
    /// Comma-separated appointment ids, at most 500.
    pub ids: String,
}

/// One reasonable adjustment, with its category and the words staff see.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Adjustment {
    pub code: String,
    pub category: String,
    pub display: String,
}

/// The live adjustments of one appointment's patient.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct AppointmentAdjustments {
    pub appointment_id: Uuid,
    pub adjustments: Vec<Adjustment>,
}

/// `GET /api/reasonable-adjustments/for-appointments?ids=a,b,c`: the live adjustments of each appointment's
/// patient, for the staff schedule: `[{appointment_id, adjustments: [{code, category, display}]}]`, only for
/// appointments whose patient has any.
#[utoipa::path(
    get,
    path = "/api/reasonable-adjustments/for-appointments",
    tag = "Patients",
    params(IdsQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<AppointmentAdjustments>>),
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
    match AdjustmentService::new(state.db.clone())
        .live_for_appointments(&ids)
        .await
    {
        Ok(pairs) => {
            let mut out: Vec<AppointmentAdjustments> = Vec::new();
            for (appointment_id, code) in pairs {
                let (category, display) = crate::adjustments::lookup(&code).unwrap_or(("", ""));
                let item = Adjustment {
                    code,
                    category: category.to_string(),
                    display: display.to_string(),
                };
                match out.last_mut() {
                    Some(last) if last.appointment_id == appointment_id => {
                        last.adjustments.push(item)
                    }
                    _ => out.push(AppointmentAdjustments {
                        appointment_id,
                        adjustments: vec![item],
                    }),
                }
            }
            ok_json(out)
        }
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct EndBody {
    pub ended_by: String,
}

/// `POST /api/reasonable-adjustments/{id}/end`: a named person ends a live adjustment. Audited.
#[utoipa::path(
    post,
    path = "/api/reasonable-adjustments/{id}/end",
    tag = "Patients",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = EndBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<AdjustmentEnded>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn end(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<EndBody>,
) -> HandlerResult {
    match AdjustmentService::new(state.db.clone())
        .end(
            id,
            &b.ended_by,
            state.clock.now(),
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok_json(AdjustmentEnded {
            id,
            status: "ended".into(),
        }),
        Err(e) => error_to_response(e),
    }
}

/// The catalogue of reasonable-adjustment codes and the system they belong to.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct AdjustmentCodes {
    pub system: String,
    pub codes: Vec<Adjustment>,
}

/// What `POST /api/reasonable-adjustments/{id}/end` sends back: the adjustment, now ended.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct AdjustmentEnded {
    pub id: Uuid,
    pub status: String,
}
