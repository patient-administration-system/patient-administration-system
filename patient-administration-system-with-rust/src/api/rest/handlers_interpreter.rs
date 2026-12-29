//! REST handlers for interpreting needs and interpreter requests (NEW-5).

use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, ok_json, request_audit_ctx};
use crate::interpreter::InterpreterService;

/// The interpreting need now on record; both fields are null when it was cleared.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct NeedRecorded {
    pub person_id: Uuid,
    #[schema(required = true, value_type = Option<crate::interpreter::InterpreterKind>)]
    pub kind: Option<String>,
    #[schema(required = true)]
    pub language: Option<String>,
}

/// An interpreter request that is now confirmed.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Confirmed {
    pub id: Uuid,
    pub status: crate::interpreter::InterpreterStatus,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct NeedBody {
    /// `spoken`, `sign`, `bsl` (legacy), `deafblind`, or null to clear.
    #[schema(value_type = Option<crate::interpreter::InterpreterKind>)]
    pub kind: Option<String>,
    /// For a spoken or sign-language interpreter: the language code (e.g. a BCP 47 / ISO 639-3 subtag such as `pl`, `ar`, `isg`, `ase` or `bfi`).
    pub language: Option<String>,
    pub recorded_by: String,
}

/// `PUT /api/patients/{id}/interpreter-need`: what interpreting the patient needs, or none. A named person;
/// audited. Each appointment still to come, and every later booking, has an interpreter request for it.
#[utoipa::path(
    put,
    path = "/api/patients/{id}/interpreter-need",
    tag = "Patients",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = NeedBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<NeedRecorded>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn set_need(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<NeedBody>,
) -> HandlerResult {
    match InterpreterService::new(state.db.clone())
        .set_need(
            id,
            b.kind.as_deref(),
            b.language.as_deref(),
            &b.recorded_by,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok((kind, language)) => ok_json(NeedRecorded {
            person_id: id,
            kind: kind.map(|k| k.as_str().to_string()),
            language,
        }),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ConfirmBody {
    pub confirmed_by: String,
    /// The interpreting service's booking reference, when it gave one.
    pub booking_ref: Option<String>,
}

/// `POST /api/interpreter-requests/{id}/confirm`: a named person confirms the interpreter is booked.
#[utoipa::path(
    post,
    path = "/api/interpreter-requests/{id}/confirm",
    tag = "Scheduling",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = ConfirmBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Confirmed>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn confirm(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<ConfirmBody>,
) -> HandlerResult {
    match InterpreterService::new(state.db.clone())
        .confirm(
            id,
            &b.confirmed_by,
            b.booking_ref.as_deref(),
            state.clock.now(),
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok_json(Confirmed {
            id,
            status: crate::interpreter::InterpreterStatus::Confirmed,
        }),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UnconfirmedQuery {
    /// How far ahead to look, in hours (1 to 336, default 36: tomorrow's clinics, checked today).
    pub within_hours: Option<i64>,
}

/// `GET /api/interpreter-requests/unconfirmed`: booked appointments starting soon whose interpreter is not
/// confirmed, soonest first; paged (NFR-23).
#[utoipa::path(
    get,
    path = "/api/interpreter-requests/unconfirmed",
    tag = "Scheduling",
    params(crate::paging::PageQuery, UnconfirmedQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::interpreter::UnconfirmedRequest>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn unconfirmed(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(q): Query<UnconfirmedQuery>,
) -> HandlerResult {
    let hours = q.within_hours.unwrap_or(36);
    if !(1..=336).contains(&hours) {
        return error_to_response(crate::Error::validation(
            "within_hours must be between 1 and 336",
        ));
    }
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match InterpreterService::new(state.db.clone())
        .unconfirmed(
            state.clock.now(),
            jiff::SignedDuration::from_hours(hours),
            page.rows(),
        )
        .await
    {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/interpreter-requests/to-cancel`: interpreters a person booked who are not needed any more, because the
/// appointment was cancelled or moved or the need changed, soonest first; paged (NFR-23). Each stays until somebody
/// says it is done, or its time has passed.
#[utoipa::path(
    get,
    path = "/api/interpreter-requests/to-cancel",
    tag = "Scheduling",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::interpreter::ToCancel>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn to_cancel(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match InterpreterService::new(state.db.clone())
        .to_cancel(state.clock.now(), page.rows())
        .await
    {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CancelledBody {
    pub done_by: String,
}

/// An interpreter somebody has cancelled with the interpreting service.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct InterpreterCancelled {
    pub id: Uuid,
    pub done_by: String,
}

/// `POST /api/interpreter-requests/to-cancel/{id}/done`: a named person has cancelled the interpreter with the
/// interpreting service, or changed the booking. Once.
#[utoipa::path(
    post,
    path = "/api/interpreter-requests/to-cancel/{id}/done",
    tag = "Scheduling",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = CancelledBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<InterpreterCancelled>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn cancelled_with_service(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(b): Json<CancelledBody>,
) -> HandlerResult {
    match InterpreterService::new(state.db.clone())
        .cancelled_with_service(
            id,
            &b.done_by,
            state.clock.now(),
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok_json(InterpreterCancelled {
            id,
            done_by: b.done_by,
        }),
        Err(e) => error_to_response(e),
    }
}
