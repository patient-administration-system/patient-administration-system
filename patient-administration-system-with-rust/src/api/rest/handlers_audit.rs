//! REST handlers for audit query.

use crate::db::sql::Conn;
use axa::extract::{Json, Path, Query};
use axum::extract::State;
use patient_administration_system_domain::arith::in_range;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::db::repositories::audit::AuditLogRepository;

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LimitQuery {
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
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

/// What another of our services showed to someone.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ShownBody {
    /// The page, as a route: `/wards/{id}`. Never an address with an id, a name or a query in it.
    pub page: String,
    /// The one patient it was about.
    #[serde(default)]
    pub person_id: Option<Uuid>,
    /// How many patients it listed, when it was not about one.
    #[serde(default)]
    pub returned: Option<u32>,
}

/// `POST /api/audit/reads`: a service that shows patients on a page of its own, from data it did not get through this
/// API, records who was shown them (FR-277). It writes the row the read of FR-190 (one patient) or FR-196 (a list)
/// would have written, marked `reported`, because it is the caller's word. The caller shows nothing when this fails.
#[utoipa::path(
    post,
    path = "/api/audit/reads",
    tag = "Audit",
    request_body = ShownBody,
    responses(
        (status = 200, description = "Recorded; the `ApiResponse` envelope", body = crate::api::ApiResponse<serde_json::Value>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn record_shown(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(b): Json<ShownBody>,
) -> HandlerResult {
    let page = b.page.as_str();
    let is_route = page.starts_with('/')
        && page.len() <= 200
        && page.bytes().all(|c| c.is_ascii_graphic())
        && !page.contains(['?', '#'])
        && page.split('/').all(|part| Uuid::parse_str(part).is_err());
    if !is_route {
        return error_to_response(crate::Error::validation(
            "page is a route such as /wards/{id}, with no id and no query in it",
        ));
    }
    let (entity_type, entity_id, context) = match (b.person_id, b.returned) {
        (Some(patient), None) => (
            "patient",
            patient,
            serde_json::json!({ "route": page, "reported": true }),
        ),
        (None, Some(n)) if n > 0 => (
            "patient_search",
            Uuid::nil(),
            serde_json::json!({ "route": page, "reported": true, "returned": n }),
        ),
        _ => {
            return error_to_response(crate::Error::validation(
                "say either person_id, for a page about one patient, or returned, at least 1, for a list",
            ));
        }
    };
    let ctx = crate::api::rest::handlers::request_audit_ctx(&headers);
    let logged = AuditLogRepository::log_with(
        &state.db,
        entity_type,
        entity_id,
        "read",
        None,
        None,
        None,
        Some(context),
        &ctx,
    )
    .await;
    match logged {
        Ok(_) => crate::api::rest::handlers::ok_json(serde_json::json!({ "recorded": true })),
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
#[into_params(parameter_in = Query)]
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
/// `entity_id` is the person, or a record merged into theirs. Useful to inspect just the PAS-owned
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
    let listed = async {
        let ids = crate::retired_ids::all_of(&state.db, person_id).await?;
        AuditLogRepository::list_for_entities(&state.db, "patient", ids, fetch).await
    };
    match listed.await {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct BalpQuery {
    /// Start of the window (inclusive); defaults to 24 hours before `to`.
    pub from: Option<jiff::Timestamp>,
    /// End of the window (exclusive); defaults to now.
    pub to: Option<jiff::Timestamp>,
    pub entity_type: Option<String>,
    pub entity_id: Option<Uuid>,
    /// At most 500; default 100.
    pub limit: Option<i64>,
    /// Where the last page ended: follow the Bundle's `next` link, which holds it, rather than making one.
    pub after: Option<String>,
}

/// The place in the export after one row: when it was written, and its id.
fn balp_place(after: &str) -> Option<(jiff::Timestamp, Uuid)> {
    let (at, id) = after.split_once('_')?;
    Some((at.parse().ok()?, id.parse().ok()?))
}

/// The address of the page of the export that follows `last`. It holds the window, so a `to` that was left out does not
/// move between two pages.
fn balp_next(
    q: &BalpQuery,
    window: (jiff::Timestamp, jiff::Timestamp),
    limit: i64,
    last: &crate::db::entities::audit_log::Model,
) -> crate::Result<String> {
    let mut asked = vec![
        ("from", window.0.to_string()),
        ("to", window.1.to_string()),
        ("limit", limit.to_string()),
        ("after", format!("{}_{}", last.at, last.id)),
    ];
    asked.extend(q.entity_type.clone().map(|t| ("entity_type", t)));
    asked.extend(q.entity_id.map(|id| ("entity_id", id.to_string())));
    let url = reqwest::Url::parse_with_params("http://pas/api/audit/balp", asked)
        .map_err(|_| crate::Error::internal("the address of the next page was not made"))?;
    Ok(match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    })
}

/// `GET /api/audit/balp`: audit rows in a window as FHIR **R4** `AuditEvent`s in the shape of IHE Basic Audit
/// Log Patterns, oldest first, as a searchset Bundle. An event names a BALP profile only when it meets that
/// profile's structural constraints (`audit_export::violations`). `total` counts the whole window, and the Bundle has a
/// `next` link when there are more than `limit`. The export is itself audited, each page of it.
#[utoipa::path(
    get,
    path = "/api/audit/balp",
    tag = "Audit",
    params(BalpQuery),
    responses(
        (status = 200, description = "A FHIR R4 Bundle of AuditEvent (`application/fhir+json; fhirVersion=4.0`)", body = serde_json::Value, content_type = "application/fhir+json"),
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
    let after = match q.after.as_deref().map(balp_place) {
        None => None,
        Some(Some(place)) => Some(place),
        Some(None) => {
            return error_to_response(crate::Error::validation(
                "after is not a place in this export: follow the next link",
            ))
            .into_response();
        }
    };
    let mut sql = " FROM audit_log WHERE at >= $1 AND at < $2".to_string();
    let mut params: Vec<crate::db::sql::Param> = vec![from.into(), to.into()];
    if let Some(t) = &q.entity_type {
        params.push(t.as_str().into());
        sql.push_str(&format!(" AND entity_type = ${}", params.len()));
    }
    if let Some(id) = q.entity_id {
        params.push(id.into());
        sql.push_str(&format!(" AND entity_id = ${}", params.len()));
    }
    let total = match state
        .db
        .count(crate::db::sql::Stmt::new(
            format!("SELECT count(*) AS n{sql}"),
            params.clone(),
        ))
        .await
    {
        Ok(n) => n,
        Err(e) => return error_to_response(e).into_response(),
    };
    if let Some((at, id)) = after {
        params.push(at.into());
        sql.push_str(&format!(" AND (at, id) > (${}", params.len()));
        params.push(id.into());
        sql.push_str(&format!(", ${})", params.len()));
    }
    params.push(crate::paging::ask_for(limit).into());
    let sql = format!("SELECT *{sql} ORDER BY at, id LIMIT ${}", params.len());
    let rows = match state
        .db
        .all_as::<audit_log::Model>(crate::db::sql::Stmt::new(sql, params))
        .await
    {
        Ok(r) => r,
        Err(e) => return error_to_response(e).into_response(),
    };
    let (rows, cut) = crate::paging::cut(rows, limit);
    let next = match rows.last().filter(|_| cut.truncated) {
        Some(last) => match balp_next(&q, (from, to), limit, last) {
            Ok(url) => Some(url),
            Err(e) => return error_to_response(e).into_response(),
        },
        None => None,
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
    let mut body = serde_json::json!({
        "resourceType": "Bundle",
        "type": "searchset",
        "total": total,
        "entry": entries,
    });
    if let Some(url) = next {
        let link = serde_json::json!([{ "relation": "next", "url": url }]);
        patient_administration_system_domain::jsonx::set(&mut body, "link", link);
    }
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "application/fhir+json; fhirVersion=4.0",
        )],
        body.to_string(),
    )
        .into_response()
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ExportQuery {
    /// Start of the window (inclusive); defaults to the start of yesterday (UTC), or to `to` less 24 hours.
    pub from: Option<jiff::Timestamp>,
    /// End of the window (exclusive); defaults to `from` plus 24 hours.
    pub to: Option<jiff::Timestamp>,
}

/// The longest window one export covers: a day, so an export is a day's file and fits in memory.
const EXPORT_MAX_HOURS: i64 = 24;
/// How long ago a window must have closed: a row written by a request still running (or on a database whose
/// clock is a little behind) could otherwise land in it after the export, and a later export of the same window
/// would then differ although nothing was changed.
const EXPORT_SETTLE_MINUTES: i64 = 5;
/// Rows read from the database at a time.
const EXPORT_BATCH: i64 = 1000;
/// The same, as a count of rows read.
const EXPORT_BATCH_ROWS: usize = 1000;

/// The window an export covers: closed, at most a day, and ended at least five minutes before `now` (FR-252).
pub(crate) fn export_window(
    q: &ExportQuery,
    now: jiff::Timestamp,
) -> crate::Result<(jiff::Timestamp, jiff::Timestamp)> {
    let day = jiff::SignedDuration::from_hours(EXPORT_MAX_HOURS);
    let (from, to) = match (q.from, q.to) {
        (Some(f), Some(t)) => (f, t),
        (Some(f), None) => (f, crate::time::plus(f, day)?),
        (None, Some(t)) => (crate::time::minus(t, day)?, t),
        (None, None) => {
            let today = crate::time::start_of_utc_day(crate::time::utc_date(now));
            (crate::time::minus(today, day)?, today)
        }
    };
    if to <= from {
        return Err(crate::Error::validation("to must be after from"));
    }
    if to.duration_since(from) > day {
        return Err(crate::Error::validation(
            "an export covers at most 24 hours; export each day on its own",
        ));
    }
    let settled = crate::time::minus(now, jiff::SignedDuration::from_mins(EXPORT_SETTLE_MINUTES))?;
    if to > settled {
        return Err(crate::Error::validation(
            "the window must have ended at least five minutes ago, so that no row can still arrive in it",
        ));
    }
    Ok((from, to))
}

/// The SHA-256 of `bytes`, as lowercase hex.
fn sha256_hex(digest: &[u8]) -> String {
    use std::fmt::Write as _;
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        // Writing to a String cannot fail.
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `GET /api/audit/export?from=…&to=…`: every audit row in a closed window of at most 24 hours, oldest first,
/// one JSON object a line, then a last line with the window, the number of rows and the SHA-256 of the lines
/// before it (FR-252). A deployment copies each day's export to storage that cannot be changed; exporting the
/// same window again later and comparing the digest shows whether any row in it was changed, added or removed
/// since. The export is itself audited (in a later window, never its own).
#[utoipa::path(
    get,
    path = "/api/audit/export",
    tag = "Audit",
    params(ExportQuery),
    responses(
        (status = 200, description = "Newline-delimited JSON (`application/x-ndjson`): one audit row a line, oldest first, then `{\"export\":\"audit_log\",\"from\",\"to\",\"rows\",\"sha256\"}`", body = String, content_type = "application/x-ndjson"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn export_ndjson(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ExportQuery>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    use sha2::{Digest, Sha256};

    use crate::db::entities::audit_log;

    let (from, to) = match export_window(&q, state.clock.now()) {
        Ok(w) => w,
        Err(e) => return error_to_response(e).into_response(),
    };
    let mut body = String::new();
    let mut hasher = Sha256::new();
    let mut count: u64 = 0;
    let mut after: Option<(jiff::Timestamp, Uuid)> = None;
    loop {
        let (sql, params): (&str, Vec<crate::db::sql::Param>) = match after {
            None => (
                "SELECT * FROM audit_log WHERE at >= $1 AND at < $2 ORDER BY at, id LIMIT $3",
                vec![from.into(), to.into(), EXPORT_BATCH.into()],
            ),
            Some((at, id)) => (
                "SELECT * FROM audit_log WHERE at >= $1 AND at < $2 AND (at, id) > ($3, $4) \
                 ORDER BY at, id LIMIT $5",
                vec![
                    from.into(),
                    to.into(),
                    at.into(),
                    id.into(),
                    EXPORT_BATCH.into(),
                ],
            ),
        };
        let rows = match state
            .db
            .all_as::<audit_log::Model>(crate::db::sql::Stmt::new(sql, params))
            .await
        {
            Ok(r) => r,
            Err(e) => return error_to_response(e).into_response(),
        };
        for row in &rows {
            let line = match serde_json::to_string(row) {
                Ok(l) => l,
                Err(e) => {
                    return error_to_response(crate::Error::internal(e.to_string()))
                        .into_response();
                }
            };
            hasher.update(line.as_bytes());
            hasher.update(b"\n");
            body.push_str(&line);
            body.push('\n');
            count = match patient_administration_system_domain::arith::add("rows", count, 1) {
                Ok(n) => n,
                Err(e) => return error_to_response(e).into_response(),
            };
        }
        match rows.last() {
            Some(last) if rows.len() >= EXPORT_BATCH_ROWS => {
                after = Some((last.at, last.id));
            }
            _ => break,
        }
    }
    let digest = sha256_hex(&hasher.finalize());
    let ctx = crate::api::rest::handlers::request_audit_ctx(&headers);
    if let Err(e) = AuditLogRepository::log_with(
        &state.db,
        "audit_export",
        Uuid::new_v4(),
        "export_ndjson",
        None,
        None,
        None,
        Some(serde_json::json!({ "from": from, "to": to, "rows": count, "sha256": digest })),
        &ctx,
    )
    .await
    {
        return error_to_response(e).into_response();
    }
    let trailer = serde_json::json!({
        "export": "audit_log", "from": from, "to": to, "rows": count, "sha256": digest,
    });
    body.push_str(&trailer.to_string());
    body.push('\n');
    (
        [(axum::http::header::CONTENT_TYPE, "application/x-ndjson")],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod export_tests {
    use super::{ExportQuery, export_window, sha256_hex};
    use crate::time::utc;

    fn q(from: Option<jiff::Timestamp>, to: Option<jiff::Timestamp>) -> ExportQuery {
        ExportQuery { from, to }
    }

    #[test]
    fn with_no_window_an_export_is_yesterday_in_utc() {
        let now = utc(2026, 12, 11, 10, 30, 0);
        let (from, to) = export_window(&q(None, None), now).unwrap();
        assert_eq!(from, utc(2026, 12, 10, 0, 0, 0));
        assert_eq!(to, utc(2026, 12, 11, 0, 0, 0));
    }

    #[test]
    fn a_window_is_closed_at_most_a_day_and_ended_five_minutes_ago() {
        let now = utc(2026, 12, 11, 10, 30, 0);
        let at = |h, m| utc(2026, 12, 11, h, m, 0);
        // One end given: the other is a day away.
        assert_eq!(
            export_window(&q(Some(at(1, 0)), None), utc(2026, 12, 12, 2, 0, 0)).unwrap(),
            (at(1, 0), utc(2026, 12, 12, 1, 0, 0))
        );
        assert_eq!(
            export_window(&q(None, Some(at(9, 0))), now).unwrap(),
            (utc(2026, 12, 10, 9, 0, 0), at(9, 0))
        );
        // Ended exactly five minutes ago: allowed; four minutes ago: refused.
        assert!(export_window(&q(Some(at(9, 0)), Some(at(10, 25))), now).is_ok());
        assert!(export_window(&q(Some(at(9, 0)), Some(at(10, 26))), now).is_err());
        // Back to front, empty, or longer than a day: refused.
        assert!(export_window(&q(Some(at(9, 0)), Some(at(8, 0))), now).is_err());
        assert!(export_window(&q(Some(at(9, 0)), Some(at(9, 0))), now).is_err());
        assert!(export_window(&q(Some(utc(2026, 12, 9, 8, 59, 0)), Some(at(9, 0))), now).is_err());
    }

    #[test]
    fn the_digest_is_lowercase_hex_of_every_byte() {
        assert_eq!(sha256_hex(&[0x00, 0x0f, 0xab, 0xff]), "000fabff");
    }
}
