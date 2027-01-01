//! REST handler for a person's disclosure log (OEMR-3, FR-239).

use axa::extract::{Path, Query};
use axum::extract::State;
use patient_administration_system_domain::arith::in_range;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, ok};

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DisclosureQuery {
    /// At most 500; default 200. The newest sends are listed, and `truncated` says whether there are older ones.
    pub limit: Option<i64>,
}

/// `GET /api/patients/{id}/disclosures`: what left this service about the person and to whom, newest first:
/// events sent by the outbox and to subscribers, messages by carrier, postal print batches and transport
/// bookings, each with its recipients, time and kind and no content (`disclosures`). A message that was sent and then
/// bounced has `bounced`. A read of the patient's
/// record, so audited as one.
#[utoipa::path(
    get,
    path = "/api/patients/{id}/disclosures",
    tag = "Patients",
    summary = "What left this service about a patient, and to whom",
    params(("id" = String, Path, description = "The person's id"), DisclosureQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    Path(person): Path<Uuid>,
    Query(q): Query<DisclosureQuery>,
) -> HandlerResult {
    let limit = match in_range("limit", q.limit.unwrap_or(200), 1, 500) {
        Ok(n) => n,
        Err(e) => return error_to_response(e),
    };
    match crate::disclosures::list(&state.db, person, limit).await {
        Ok(v) => ok(v),
        Err(e) => error_to_response(e),
    }
}
