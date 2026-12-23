//! REST handlers for delivery receipts and contact hygiene (NOT-4, CAS-9).

use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, request_audit_ctx};
use crate::api::rest::handlers::{ok, ok_json};

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ReceiptBody {
    pub carrier: String,
    /// The carrier's id for this report. The idempotency key with the carrier name.
    pub receipt_id: String,
    /// Our letter id, which we gave the carrier as the message's reference.
    pub letter_id: Uuid,
    /// `delivered`, `bounced` or `replied`.
    pub event: String,
    /// A short reason code for a bounce.
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default, deserialize_with = "crate::entry_time::optional")]
    pub occurred_at: Option<Timestamp>,
}

/// `POST /api/write-back/receipts`: a carrier reports what happened to a message. Carrier-authenticated like
/// the other write-back endpoints; a repeated report changes nothing.
#[utoipa::path(
    post,
    path = "/api/write-back/receipts",
    tag = "Write back",
    request_body = ReceiptBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::receipts::Receipt>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn post_receipt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<ReceiptBody>,
) -> HandlerResult {
    match state
        .receipts
        .record(
            &b.carrier,
            &b.receipt_id,
            b.letter_id,
            &b.event,
            b.detail.as_deref(),
            b.occurred_at,
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/letters/{id}/receipts`: what the carrier has said about one message.
#[utoipa::path(
    get,
    path = "/api/letters/{id}/receipts",
    tag = "Letters",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::receipts::LetterReceipt>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn letter_receipts(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match state.receipts.for_letter(id).await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
pub struct ReturnedBody {
    /// A short reason code from the envelope, such as `gone_away` or `addressee_unknown`.
    pub reason: Option<String>,
}

/// `POST /api/letters/{id}/returned`: a printed letter came back by post (TSC-8). Recorded once as a bounce:
/// the letter is failed, the patient joins the contact problems, and the work queue asks a person to phone.
#[utoipa::path(
    post,
    path = "/api/letters/{id}/returned",
    tag = "Letters",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = ReturnedBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::receipts::Receipt>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn letter_returned(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<ReturnedBody>,
) -> HandlerResult {
    match state
        .receipts
        .record_returned(id, body.reason.as_deref(), &request_audit_ctx(&headers))
        .await
    {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ProblemsQuery {
    pub since_days: Option<i64>,
}

/// `GET /api/contact-problems`: patients whose messages have bounced since a person last dealt with them.
#[utoipa::path(
    get,
    path = "/api/contact-problems",
    tag = "Contact problems",
    params(crate::paging::PageQuery, ProblemsQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::receipts::ContactProblem>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn contact_problems(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(q): Query<ProblemsQuery>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match state
        .receipts
        .contact_problems(q.since_days.unwrap_or(90), page.rows())
        .await
    {
        Ok(v) => crate::api::rest::handlers::ok_cursor_page(&page, v),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[schema(as = handlers_receipts::ResolveBody)]
pub struct ResolveBody {
    pub resolved_by: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// `POST /api/contact-problems/{person_id}/resolve`: a person has dealt with the patient's contact details.
#[utoipa::path(
    post,
    path = "/api/contact-problems/{person_id}/resolve",
    tag = "Contact problems",
    params(("person_id" = String, Path, description = "Path parameter `person_id`")),
    request_body = ResolveBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::api::Nothing>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn resolve_problem(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(person_id): Path<Uuid>,
    Json(b): Json<ResolveBody>,
) -> HandlerResult {
    match state
        .receipts
        .resolve_problem(
            person_id,
            &b.resolved_by,
            b.note.as_deref(),
            &request_audit_ctx(&headers),
        )
        .await
    {
        Ok(()) => ok(Value::Null),
        Err(e) => error_to_response(e),
    }
}
