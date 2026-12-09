//! FHIR Bulk Data export routes (OEMR-7, FHIR Bulk Data Access 2.0): kick-off, status, cancel and file download.
//! The work is in [§crate::exports§]. Only the client that asked may poll, cancel or download a job; anyone else
//! is told it does not exist.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use uuid::Uuid;

use super::operation_outcome;
use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::handlers::audit_ctx;
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::db::repositories::audit::UserContext;
use crate::exports::{self, Keys, Status, fhir_bulk};

fn outcome(status: StatusCode, code: &str, text: impl Into<String>) -> Response {
    (status, Json(operation_outcome::error(code, text))).into_response()
}

fn failed(e: &Error) -> Response {
    match e {
        Error::Validation(m) => outcome(StatusCode::BAD_REQUEST, "invalid", m.clone()),
        Error::Config(m) => outcome(StatusCode::SERVICE_UNAVAILABLE, "not-supported", m.clone()),
        Error::NotFound(_) => outcome(StatusCode::NOT_FOUND, "not-found", "no such export"),
        other => {
            tracing::error!(target: "pas::exports", "bulk export: {other}");
            outcome(
                StatusCode::INTERNAL_SERVER_ERROR,
                "exception",
                "the export could not be served",
            )
        }
    }
}

/// The job, if it exists and the caller asked for it.
async fn own_job(
    state: &AppState,
    id: Uuid,
    ctx: &UserContext,
) -> Result<exports::Job, Box<Response>> {
    match exports::find(&state.db, id).await {
        Ok(Some(job))
            if job.kind == fhir_bulk::KIND && Some(&job.requested_by) == ctx.user_id.as_ref() =>
        {
            Ok(job)
        }
        Ok(_) => Err(Box::new(outcome(
            StatusCode::NOT_FOUND,
            "not-found",
            "no such export",
        ))),
        Err(e) => Err(Box::new(failed(&e))),
    }
}

/// §GET /fhir/$export§: queue a system-level export and answer §202§ with where to poll.
#[utoipa::path(
    get,
    path = "/fhir/$export",
    tag = "FHIR",
    summary = "Start a bulk export",
    params(
        ("_type" = Option<String>, Query, description = "Comma-separated: Appointment, Encounter, Slot, Schedule (default all)"),
        ("_since" = Option<String>, Query, description = "Only resources changed after this instant"),
        ("_outputFormat" = Option<String>, Query, description = "application/fhir+ndjson (the default and only format)"),
    ),
    responses(
        (status = 202, description = "Queued; Content-Location is the status URL"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server error, or no PAS_EXPORT_KEY; an OperationOutcome"),
    )
)]
pub async fn kick_off(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    // An unreadable Prefer header is refused as one, not read as no header (RCA-IN-3).
    let async_asked = match headers.get("prefer").map(|v| v.to_str()) {
        None => false,
        Some(Ok(p)) => p.split(',').any(|p| p.trim() == "respond-async"),
        Some(Err(_)) => {
            return outcome(
                StatusCode::BAD_REQUEST,
                "invalid",
                "the Prefer header is not readable",
            );
        }
    };
    if !async_asked {
        return outcome(
            StatusCode::BAD_REQUEST,
            "invalid",
            "a bulk export needs Prefer: respond-async",
        );
    }
    if let Err(e) = Keys::from_env() {
        return failed(&e);
    }
    let params = match fhir_bulk::parse(&query) {
        Ok(p) => p,
        Err(e) => return failed(&e),
    };
    let base = super::r5::base_url(&headers);
    let request = format!(
        "{base}/$export{}",
        if query.is_empty() {
            String::new()
        } else {
            format!(
                "?{}",
                query
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("&")
            )
        }
    );
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    match exports::queue(&state.db, fhir_bulk::KIND, &request, params.to_json(), &ctx).await {
        Ok(id) => {
            let mut r = StatusCode::ACCEPTED.into_response();
            if let Ok(v) = HeaderValue::from_str(&format!("{base}/$export-status/{id}")) {
                r.headers_mut().insert(header::CONTENT_LOCATION, v);
            }
            r
        }
        Err(e) => failed(&e),
    }
}

/// §GET /fhir/$export-status/{id}§: §202§ with progress while it is built, the manifest when it is done.
#[utoipa::path(
    get,
    path = "/fhir/$export-status/{id}",
    tag = "FHIR",
    summary = "Poll a bulk export",
    params(("id" = Uuid, Path, description = "The export")),
    responses(
        (status = 200, description = "The manifest: transactionTime, request, requiresAccessToken and one output entry per file"),
        (status = 202, description = "Still being built; X-Progress and Retry-After"),
        (status = "4XX", description = "Unknown, cancelled (404) or expired (410); an OperationOutcome"),
        (status = "5XX", description = "The export failed; an OperationOutcome"),
    )
)]
pub async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let job = match own_job(&state, id, &ctx).await {
        Ok(j) => j,
        Err(r) => return *r,
    };
    match job.status {
        Status::Queued | Status::Running => {
            let mut r = StatusCode::ACCEPTED.into_response();
            let h = r.headers_mut();
            if let Ok(v) = HeaderValue::from_str(&format!("{} resources", job.progress)) {
                h.insert("x-progress", v);
            }
            h.insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
            r
        }
        Status::Done => {
            let files = match exports::files(&state.db, id).await {
                Ok(f) => f,
                Err(e) => return failed(&e),
            };
            let base = super::r5::base_url(&headers);
            let output: Vec<_> = files
                .iter()
                .map(|f| json!({ "type": f.resource_type, "url": format!("{base}/$export-file/{id}/{}", f.seq), "count": f.count }))
                .collect();
            Json(json!({
                "transactionTime": job.transaction_time,
                "request": job.request,
                "requiresAccessToken": true,
                "output": output,
                "error": [],
                // When the files are deleted; not part of the specification's manifest.
                "extension": { "expires": job.expires_at },
            }))
            .into_response()
        }
        Status::Failed => outcome(
            StatusCode::INTERNAL_SERVER_ERROR,
            "exception",
            "the export failed; ask again",
        ),
        Status::Expired => outcome(
            StatusCode::GONE,
            "not-found",
            "the export has expired; ask again",
        ),
        Status::Cancelled => outcome(StatusCode::NOT_FOUND, "not-found", "no such export"),
    }
}

/// §DELETE /fhir/$export-status/{id}§: cancel the export and delete its files.
#[utoipa::path(
    delete,
    path = "/fhir/$export-status/{id}",
    tag = "FHIR",
    summary = "Cancel a bulk export",
    params(("id" = Uuid, Path, description = "The export")),
    responses(
        (status = 202, description = "Cancelled; its files are deleted"),
        (status = "4XX", description = "Unknown or already ended; an OperationOutcome"),
        (status = "5XX", description = "Server error; an OperationOutcome"),
    )
)]
pub async fn cancel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    if let Err(r) = own_job(&state, id, &ctx).await {
        return *r;
    }
    match exports::cancel(&state.db, id, &ctx).await {
        Ok(true) => StatusCode::ACCEPTED.into_response(),
        Ok(false) => outcome(StatusCode::NOT_FOUND, "not-found", "no such export"),
        Err(e) => failed(&e),
    }
}

/// §GET /fhir/$export-file/{id}/{seq}§: one file of a finished export, as NDJSON. Each download is logged.
#[utoipa::path(
    get,
    path = "/fhir/$export-file/{id}/{seq}",
    tag = "FHIR",
    summary = "Download a bulk export file",
    params(("id" = Uuid, Path, description = "The export"), ("seq" = i32, Path, description = "The file, from the manifest")),
    responses(
        (status = 200, description = "application/fhir+ndjson"),
        (status = "4XX", description = "Unknown, cancelled or expired; an OperationOutcome"),
        (status = "5XX", description = "Server error; an OperationOutcome"),
    )
)]
pub async fn file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, seq)): Path<(Uuid, i32)>,
) -> Response {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    if let Err(r) = own_job(&state, id, &ctx).await {
        return *r;
    }
    let keys = match Keys::from_env() {
        Ok(k) => k,
        Err(e) => return failed(&e),
    };
    match exports::download(&state.db, &keys, id, seq, &ctx).await {
        Ok(body) => ([(header::CONTENT_TYPE, "application/fhir+ndjson")], body).into_response(),
        Err(e) => failed(&e),
    }
}
