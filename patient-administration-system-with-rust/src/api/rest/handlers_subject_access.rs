//! REST handler for the subject access export (OEMR-2, FR-238).

use axa::extract::Path;
use axum::extract::State;
use axum::http::HeaderMap;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response, ok, request_audit_ctx};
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
    let export = match crate::subject_access::export(&state.db, person).await {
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
