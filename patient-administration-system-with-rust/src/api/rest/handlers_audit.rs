//! REST handlers for audit query.

use crate::db::sql::Conn;
use axa::extract::{Path, Query};
use axum::extract::State;
use patient_administration_system_domain::arith::in_range;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::db::repositories::audit::AuditLogRepository;

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct LimitQuery {
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct EntityQuery {
    pub entity_type: String,
    pub entity_id: Uuid,
}

/// `GET /api/audit/recent?limit=N`.
#[utoipa::path(
    get,
    path = "/api/audit/recent",
    tag = "Audit",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::db::entities::audit_log::Model>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_recent(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 50) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    let fetch = page.rows();
    match AuditLogRepository::list_recent(&state.db, fetch).await {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/audit/entity?entity_type=…&entity_id=…&limit=N`.
#[utoipa::path(
    get,
    path = "/api/audit/entity",
    tag = "Audit",
    params(crate::paging::PageQuery, EntityQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::db::entities::audit_log::Model>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_for_entity(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(q): Query<EntityQuery>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 50) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    let fetch = page.rows();
    match AuditLogRepository::list_for_entity(&state.db, &q.entity_type, q.entity_id, fetch).await {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct ActorQuery {
    /// The actor as the audit log recorded it: a token subject, or `svc:<service> for <person>`.
    pub user_id: Option<String>,
    /// The address the request came from, IPv4 or IPv6.
    pub user_ip: Option<String>,
    /// Start of the window (inclusive); defaults to 24 hours before `to`.
    pub from: Option<jiff::Timestamp>,
    /// End of the window (exclusive); defaults to now.
    pub to: Option<jiff::Timestamp>,
}

/// `GET /api/audit/actor?user_id=…` or `?user_ip=…`, with `from` and `to`: everything one account did, or
/// everything done from one address, in a window of at most 31 days, newest first (FR-247). It answers the
/// first question of an incident: what did this account, or this address, read and change. Exactly one of
/// `user_id` and `user_ip` is given. The query is itself audited, with who asked and about whom.
#[utoipa::path(
    get,
    path = "/api/audit/actor",
    tag = "Audit",
    params(crate::paging::PageQuery, ActorQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::db::entities::audit_log::Model>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_for_actor(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(q): Query<ActorQuery>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 50) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    let (user_id, user_ip, from, to) = match actor_window(&q, state.clock.now()) {
        Ok(w) => w,
        Err(e) => return error_to_response(e),
    };
    let rows = match AuditLogRepository::list_for_actor(
        &state.db,
        user_id.as_deref(),
        user_ip.as_deref(),
        from,
        to,
        page.rows(),
    )
    .await
    {
        Ok(rows) => rows,
        Err(e) => return error_to_response(e),
    };
    let ctx = crate::api::rest::handlers::request_audit_ctx(&headers);
    if let Err(e) = AuditLogRepository::log_with(
        &state.db,
        "audit_query",
        Uuid::new_v4(),
        "query_actor",
        None,
        None,
        None,
        Some(serde_json::json!({
            "user_id": user_id, "user_ip": user_ip, "from": from, "to": to,
        })),
        &ctx,
    )
    .await
    {
        return error_to_response(e);
    }
    crate::api::rest::handlers::ok_cursor_page(&page, rows)
}

/// What an actor query asks for: one account or one address, never both and never neither, and a window of at
/// most 31 days ending at `to` (default now) and starting at `from` (default 24 hours before).
fn actor_window(
    q: &ActorQuery,
    now: jiff::Timestamp,
) -> crate::Result<(
    Option<String>,
    Option<String>,
    jiff::Timestamp,
    jiff::Timestamp,
)> {
    let text = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let (user_id, user_ip) = match (text(&q.user_id), text(&q.user_ip)) {
        (Some(id), None) => (Some(id), None),
        // The log holds an address in its normal form, so `2001:DB8::1` finds `2001:db8::1`.
        (None, Some(ip)) => match ip.parse::<std::net::IpAddr>() {
            Ok(ip) => (None, Some(ip.to_string())),
            Err(_) => {
                return Err(crate::Error::validation(
                    "user_ip must be an IPv4 or IPv6 address",
                ));
            }
        },
        _ => {
            return Err(crate::Error::validation(
                "give user_id or user_ip, one and not both",
            ));
        }
    };
    let to = q.to.unwrap_or(now);
    let from = match q.from {
        Some(f) => f,
        None => crate::time::minus(to, jiff::SignedDuration::from_hours(24))?,
    };
    if to <= from {
        return Err(crate::Error::validation("to must be after from"));
    }
    if to.duration_since(from) > crate::time::days(31) {
        return Err(crate::Error::validation(
            "the window can be at most 31 days",
        ));
    }
    Ok((user_id, user_ip, from, to))
}

/// `GET /api/patients/:id/audit/local` — PAS-local audit rows whose
/// `entity_id == person_id`. Useful to inspect just the PAS-owned
/// actions taken against the person (admit, charge, letter, etc.). The
/// proxy variant `/api/patients/:id/audit` (in `upstream_proxy`) hits
/// the upstream service for demographic-mutation audit.
#[utoipa::path(
    get,
    path = "/api/patients/{id}/audit/local",
    tag = "Patients",
    params(crate::paging::PageQuery, ("id" = String, Path, description = "Path parameter `id`"), ),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::db::entities::audit_log::Model>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_local_for_person(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Path(person_id): Path<Uuid>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 50) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    let fetch = page.rows();
    match AuditLogRepository::list_for_entity(&state.db, "patient", person_id, fetch).await {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct BalpQuery {
    /// Start of the window (inclusive); defaults to 24 hours before `to`.
    pub from: Option<jiff::Timestamp>,
    /// End of the window (exclusive); defaults to now.
    pub to: Option<jiff::Timestamp>,
    pub entity_type: Option<String>,
    pub entity_id: Option<Uuid>,
    /// At most 500; default 100.
    pub limit: Option<i64>,
}

/// `GET /api/audit/balp`: audit rows in a window as FHIR **R4** `AuditEvent`s in the shape of IHE Basic Audit
/// Log Patterns, oldest first, as a searchset Bundle. An event names a BALP profile only when it meets that
/// profile's structural constraints (`audit_export::violations`). The export is itself audited.
#[utoipa::path(
    get,
    path = "/api/audit/balp",
    tag = "Audit",
    params(BalpQuery),
    responses(
        (status = 200, description = "A FHIR R4 Bundle of AuditEvent (`application/fhir+json; fhirVersion=4.0`)"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn export_balp(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<BalpQuery>,
) -> axum::response::Response {
    use axum::response::IntoResponse;

    use crate::db::entities::audit_log;

    let now = state.clock.now();
    let to = q.to.unwrap_or(now);
    let from = match q.from {
        Some(f) => f,
        None => match crate::time::minus(to, jiff::SignedDuration::from_hours(24)) {
            Ok(f) => f,
            Err(e) => return error_to_response(e).into_response(),
        },
    };
    if to <= from {
        return error_to_response(crate::Error::validation("to must be after from"))
            .into_response();
    }
    if to.duration_since(from) > crate::time::days(31) {
        return error_to_response(crate::Error::validation(
            "the window can be at most 31 days",
        ))
        .into_response();
    }
    let limit = match in_range("limit", q.limit.unwrap_or(100), 1, 500) {
        Ok(n) => n,
        Err(e) => return error_to_response(e).into_response(),
    };
    let mut sql = "SELECT * FROM audit_log WHERE at >= $1 AND at < $2".to_string();
    let mut params: Vec<crate::db::sql::Param> = vec![from.into(), to.into()];
    if let Some(t) = &q.entity_type {
        params.push(t.as_str().into());
        sql.push_str(&format!(" AND entity_type = ${}", params.len()));
    }
    if let Some(id) = q.entity_id {
        params.push(id.into());
        sql.push_str(&format!(" AND entity_id = ${}", params.len()));
    }
    params.push(limit.into());
    sql.push_str(&format!(" ORDER BY at, id LIMIT ${}", params.len()));
    let rows = match state
        .db
        .all_as::<audit_log::Model>(crate::db::sql::Stmt::new(sql, params))
        .await
    {
        Ok(r) => r,
        Err(e) => return error_to_response(e).into_response(),
    };
    let server = crate::config::env::text("HOSTNAME");
    let entries: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            serde_json::json!({ "resource": crate::audit_export::to_audit_event(r, server.as_deref()) })
        })
        .collect();
    let ctx = crate::api::rest::handlers::request_audit_ctx(&headers);
    if let Err(e) = AuditLogRepository::log_with(
        &state.db,
        "audit_export",
        Uuid::new_v4(),
        "export_balp",
        None,
        None,
        None,
        Some(serde_json::json!({
            "from": from, "to": to, "entity_type": q.entity_type, "entity_id": q.entity_id,
            "count": entries.len(),
        })),
        &ctx,
    )
    .await
    {
        return error_to_response(e).into_response();
    }
    let body = serde_json::json!({
        "resourceType": "Bundle",
        "type": "searchset",
        "total": entries.len(),
        "entry": entries,
    });
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "application/fhir+json; fhirVersion=4.0",
        )],
        body.to_string(),
    )
        .into_response()
}
