//! REST handler for the subject access export (OEMR-2, FR-238).

use axa::extract::Path;
use axum::extract::State;
use axum::http::HeaderMap;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, ok, request_audit_ctx};
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::db::repositories::audit::AuditLogRepository;

/// `GET /api/patients/{id}/subject-access`: every row PAS holds about the person, one array per table, with the
/// tables not exported and why (`subject_access`). Demographics stay with person-service
/// (`/api/patients/{id}/export`). Administrator only; written to the audit as an `export` with its counts, and the
/// export is refused if that row cannot be written.
#[utoipa::path(
    get,
    path = "/api/patients/{id}/subject-access",
    tag = "Patients",
    summary = "Everything this service holds about a patient",
    params(("id" = String, Path, description = "The person's id")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn subject_access(
    State(state): State<AppState>,
    Path(person): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    // An opt-out can be held against a number alone. Without person-service the export would leave it out and not say so.
    let addresses = match &state.person_client {
        None => Vec::new(),
        Some(client) => match client
            .get(person, &user_context_from_headers(&headers))
            .await
        {
            Ok(p) => addresses_in(&p.data),
            Err(Error::NotFound(_)) => Vec::new(),
            Err(e) => return error_to_response(e),
        },
    };
    let export = match crate::subject_access::export(&state.db, person, addresses).await {
        Ok(v) => v,
        Err(e) => return error_to_response(e),
    };
    // Only the tables that held something, so the audit row stays short.
    let held: Map<String, Value> = export
        .get("counts")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter(|(_, n)| n.as_u64().is_some_and(|n| n > 0))
                .map(|(k, n)| (k.clone(), n.clone()))
                .collect()
        })
        // No counts means nothing was held.
        .unwrap_or_else(Map::new);
    let context = json!({
        "route": "/api/patients/{id}/subject-access",
        "total": export.get("total").cloned().unwrap_or(Value::Null),
        "counts": held,
    });
    let ctx = request_audit_ctx(&headers);
    if let Err(e) = AuditLogRepository::log_with(
        &state.db,
        "patient",
        person,
        "export",
        None,
        None,
        None,
        Some(context),
        &ctx,
    )
    .await
    {
        return error_to_response(e);
    }
    ok(export)
}

/// The telephone numbers and email addresses in a record of person-service, whatever their state.
fn addresses_in(person: &Map<String, Value>) -> Vec<String> {
    person
        .get("telecom")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("value").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}
