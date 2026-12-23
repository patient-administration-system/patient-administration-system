//! Shared REST handler pieces: the `ApiResponse` helpers (`ok`, `ok_json`), the error mapping
//! (`error_to_response`), the audit-context helpers, and `GET /api/health`. The domain handlers live in the
//! `handlers_*` modules and `upstream_proxy`, wired up in `routes.rs`.

use axa::extract::Json;
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::Value;

use crate::Error;
use crate::api::rest::AppState;
use crate::api::{ApiResponse, problem};

/// Standard handler return type: an `ApiResponse` on success, an RFC 9457 problem otherwise.
pub type HandlerResult = Response;

/// Map a service-layer [`Error`] onto an HTTP status code + machine-readable
/// error code.
pub fn error_to_response(err: impl Into<Error>) -> HandlerResult {
    let err = crate::db::sql::or_unknown_record(err.into());
    let (status, code) = match &err {
        Error::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
        Error::Validation(_) => (StatusCode::BAD_REQUEST, "validation"),
        Error::Unprocessable(_) => (StatusCode::UNPROCESSABLE_ENTITY, "unprocessable_entity"),
        Error::InvalidStateTransition(_) => (StatusCode::CONFLICT, "invalid_state_transition"),
        Error::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
        Error::PreconditionFailed(_) => (StatusCode::PRECONDITION_FAILED, "precondition_failed"),
        Error::PreconditionRequired(_) => {
            (StatusCode::PRECONDITION_REQUIRED, "precondition_required")
        }
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
        Error::Database(_) => (StatusCode::INTERNAL_SERVER_ERROR, "database"),
        Error::Search(_) => (StatusCode::INTERNAL_SERVER_ERROR, "search"),
        Error::Streaming(_) | Error::DeliveryRejected(_) | Error::DeliveryDeferred { .. } => {
            (StatusCode::INTERNAL_SERVER_ERROR, "streaming")
        }
        Error::Fhir(_) => (StatusCode::BAD_REQUEST, "FHIR"),
        Error::Render(_) => (StatusCode::INTERNAL_SERVER_ERROR, "render"),
        Error::Config(_) => (StatusCode::INTERNAL_SERVER_ERROR, "config"),
        Error::Upstream(_) => (StatusCode::SERVICE_UNAVAILABLE, "upstream_unavailable"),
        Error::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    };
    problem(status, code, err.client_message()).into_response()
}

/// The `?limit=` of a list request (see [`crate::paging`]).
#[derive(Debug, Default, serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LimitQuery {
    pub limit: Option<i64>,
}

/// `200` with `value` in the `ApiResponse` envelope. Single-object responses carrying `person_id`
/// attach [`crate::api::rest::read_audit::PatientRead`] so `GET` reads of patient-owned resources are
/// audited automatically (FR-190 / FR-196).
pub fn ok(value: Value) -> HandlerResult {
    let patient = crate::api::rest::read_audit::person_in(&value);
    let mut res = (StatusCode::OK, Json(ApiResponse::ok(value))).into_response();
    if let Some(person_id) = patient {
        res.extensions_mut()
            .insert(crate::api::rest::read_audit::PatientRead(person_id));
    }
    res
}

/// `200` with `value` serialized into the envelope. A value that cannot be serialized is a logged `500`,
/// never a silent `null` (QUAL-27).
pub fn ok_json<T: serde::Serialize>(value: T) -> HandlerResult {
    match serde_json::to_value(value) {
        Ok(v) => ok(v),
        Err(e) => error_to_response(Error::internal(format!(
            "response could not be serialized: {e}"
        ))),
    }
}

/// `200` with a list: at most `limit` rows, and `meta` saying whether there were more (QUAL-14). Ask the
/// service for [`crate::paging::ask_for`]`(limit)` rows so there is one to tell the difference.
pub fn ok_page<T: serde::Serialize>(rows: Vec<T>, limit: i64) -> HandlerResult {
    let (rows, meta) = crate::paging::cut(rows, limit);
    ok_json_page(rows, meta)
}

/// `200` with one page of a list (see [`crate::paging`]): at most the page's limit, `meta` saying whether there
/// were more and where the next page is, and the same as `Link: rel="next"`. Ask the service for
/// [`crate::paging::Page::rows`] so there is one row to tell the difference.
pub fn ok_cursor_page<T: serde::Serialize>(
    page: &crate::paging::Page,
    rows: Vec<T>,
) -> HandlerResult {
    let (rows, meta) = page.cut(rows);
    with_next_link(ok_json_page(rows, meta.clone()), &meta, page)
}

/// A page of a list of changes (TSC-6), whose next page starts after its last row.
pub fn ok_changed_page<T: serde::Serialize>(
    uri: &axum::http::Uri,
    page: &crate::paging::Page,
    rows: Vec<T>,
    of: impl Fn(&T) -> crate::paging::Changed,
) -> HandlerResult {
    let (rows, meta) = match page.cut_changed(uri, rows, of) {
        Ok(cut) => cut,
        Err(e) => return error_to_response(e),
    };
    let mut response = ok_json_page(rows, meta.clone());
    if let Some(next) = &meta.next
        && response.status().is_success()
        && let Ok(link) = axum::http::HeaderValue::from_str(&format!("<{next}>; rel=\"next\""))
    {
        response
            .headers_mut()
            .insert(axum::http::header::LINK, link);
    }
    response
}

/// Add `Link: rel="next"` to a page's response when `meta` says there is a next page.
pub fn with_next_link(
    mut response: HandlerResult,
    meta: &crate::paging::PageMeta,
    page: &crate::paging::Page,
) -> HandlerResult {
    if meta.next.is_some()
        && response.status().is_success()
        && let Some(link) = page.link()
    {
        response
            .headers_mut()
            .insert(axum::http::header::LINK, link);
    }
    response
}

/// `200` with a value that holds a list, and `meta` saying whether that list was cut short: for a body with more
/// in it than the list, such as a summary of every row (QUAL-47).
pub fn ok_json_page<T: serde::Serialize>(value: T, meta: crate::paging::PageMeta) -> HandlerResult {
    match serde_json::to_value(value) {
        Ok(v) => {
            // A list of people is a read of their data (OFH-2): say so, for the read audit.
            let listed = crate::api::rest::read_audit::people_in(&v);
            let mut response =
                (StatusCode::OK, Json(ApiResponse::ok_page(v, meta))).into_response();
            if let Some(n) = listed {
                response
                    .extensions_mut()
                    .insert(crate::api::rest::read_audit::PeopleListed(Some(n)));
            }
            response
        }
        Err(e) => error_to_response(Error::internal(format!(
            "response could not be serialized: {e}"
        ))),
    }
}

/// The audit context of a request, from its headers.
pub fn request_audit_ctx(
    headers: &axum::http::HeaderMap,
) -> crate::db::repositories::audit::UserContext {
    audit_ctx(&crate::api::rest::upstream_proxy::user_context_from_headers(headers))
}

/// The audit context of a request: who, from where, with what client.
pub fn audit_ctx(uc: &crate::upstream::UserContext) -> crate::db::repositories::audit::UserContext {
    crate::db::repositories::audit::UserContext {
        user_id: uc.user_id.clone(),
        user_ip: uc.user_ip.clone(),
        user_agent: uc.user_agent.clone(),
    }
}

/// `GET /api/health` — the database, the upstream services, and the workers that move messages (NFR-28, NFR-34).
///
/// `status` is `degraded` when the database or a configured service is not answering, or the database answers and cannot
/// be read, still with HTTP 200,
/// so a probe does not pull a replica out of rotation for a fault every replica shares. It is also `degraded`
/// when the outbox dispatcher has stalled (no finished tick for three intervals) or is failing (its last three
/// ticks or more ended in an error, a panic or no database connection), when the oldest undelivered
/// event is older than `PAS_OUTBOX_STALE_SECONDS`, when an MLLP listener this process started has stopped, or when
/// a job this process runs has not succeeded for twice its interval, at least a minute (`stale_jobs`, OEMR-5):
/// a health check that stays green while nothing is delivered is the failure this guards against. A worker
/// with no data yet says `unknown`, never `ok`.
#[utoipa::path(
    get,
    path = "/api/health",
    tag = "Health",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Health>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn health(State(state): State<AppState>) -> HandlerResult {
    let db_ok = axa_postgres_sqlx::ping(&state.db)
        .await
        .map(|_| true)
        .unwrap_or(false);
    let upstream = state
        .upstream_probe
        .check(state.person_client.as_ref(), state.worker_client.as_ref())
        .await;
    // The outbox and the job records are read at the same time, each in one statement, so under load the
    // check waits for a pooled connection twice (the ping, then these), not five times in turn (PERF-4).
    let (outbox, stale_jobs) =
        tokio::join!(outbox_health(&state, db_ok), stale_jobs(&state, db_ok));
    // A database that answers and cannot be read (a restore that failed, a permission taken away) is no more use than
    // one that does not answer, and what it could not say is not good news (FND-119).
    let readable = outbox.readable && stale_jobs.is_some();
    // RCA-DECL-1: no record of the jobs is no list of late ones; `readable` says so.
    let stale_jobs = stale_jobs.unwrap_or(Vec::new());
    let mllp = crate::hl7v2::listener::listener_state();
    let (hl7_quiet, outbox_quiet) = crate::metrics::silence_at(jiff::Timestamp::now().as_second());
    let status = if db_ok
        && readable
        && !upstream.is_degraded()
        && !outbox.degraded
        && mllp != "stopped"
        && stale_jobs.is_empty()
    {
        "ok"
    } else {
        "degraded"
    };
    let database = match (db_ok, readable) {
        (true, true) => "ok",
        (true, false) => "unreadable",
        (false, _) => "unreachable",
    };
    ok_json(Health {
        status,
        database,
        person_service: upstream.person_service.as_str(),
        worker_service: upstream.worker_service.as_str(),
        outbox: OutboxState {
            dispatcher: outbox.dispatcher,
            oldest_undelivered_seconds: outbox.oldest_seconds,
            held_behind_dead_letters: outbox.held,
            dead_letters: outbox.dead_letters,
        },
        mllp_listener: mllp,
        stale_jobs,
        // Information for silence alarms, never a fault here: how quiet is normal depends on the hour.
        hl7_last_received_seconds_ago: hl7_quiet,
        outbox_last_delivered_seconds_ago: outbox_quiet,
    })
}

/// What `GET /api/health` reports: `status` is `ok` or `degraded`, and the parts it was judged from.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct Health {
    pub status: &'static str,
    /// `ok`, `unreachable`, or `unreadable` when it answers and what is in it cannot be read.
    pub database: &'static str,
    pub person_service: &'static str,
    pub worker_service: &'static str,
    pub outbox: OutboxState,
    /// The HL7 v2 MLLP listener: `accepting`, `stopped` or another state it reports.
    pub mllp_listener: &'static str,
    /// Jobs this process runs that have not succeeded for twice their interval.
    pub stale_jobs: Vec<String>,
    #[schema(required = true)]
    pub hl7_last_received_seconds_ago: Option<i64>,
    #[schema(required = true)]
    pub outbox_last_delivered_seconds_ago: Option<i64>,
}

/// The outbox part of the health report.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct OutboxState {
    pub dispatcher: &'static str,
    /// `null` when nothing waits, or the database could not say.
    #[schema(required = true)]
    pub oldest_undelivered_seconds: Option<i64>,
    #[schema(required = true)]
    pub held_behind_dead_letters: Option<u64>,
    #[schema(required = true)]
    pub dead_letters: Option<u64>,
}

struct OutboxHealth {
    dispatcher: &'static str,
    /// `None` when nothing waits, or the database could not say.
    oldest_seconds: Option<i64>,
    held: Option<u64>,
    dead_letters: Option<u64>,
    /// Whether the database said how the outbox stands.
    readable: bool,
    degraded: bool,
}

/// A job this process runs that has not succeeded for twice its interval, by the record every replica shares
/// (OEMR-5). Jobs it does not run (a retired one, another replica's) are not its to answer for.
///
/// `None` when the record could not be read.
async fn stale_jobs(state: &AppState, db_ok: bool) -> Option<Vec<String>> {
    if !db_ok {
        return None;
    }
    let here = crate::metrics::registered_jobs();
    match crate::jobs::statuses(&state.db).await {
        Ok(all) => Some(
            all.into_iter()
                .filter(|j| j.stale && here.contains(&j.name))
                .map(|j| j.name)
                .collect(),
        ),
        Err(e) => {
            tracing::error!(error = %e, "the job records could not be read for health");
            None
        }
    }
}

async fn outbox_health(state: &AppState, db_ok: bool) -> OutboxHealth {
    use crate::db::repositories::outbox::OutboxRepository;
    let dispatcher = crate::metrics::job_health("outbox");
    // A staleness limit that is set and unusable is reported, and the outbox then counts as degraded (RCA-IN-2).
    let stale = crate::config::env::int("PAS_OUTBOX_STALE_SECONDS");
    if let Err(e) = &stale {
        tracing::error!(error = %e, "the outbox staleness setting is unusable");
    }
    let counts = if db_ok {
        OutboxRepository::health_counts(&state.db)
            .await
            .inspect_err(|e| tracing::error!(error = %e, "the outbox could not be read for health"))
            .ok()
    } else {
        None
    };
    let readable = counts.is_some();
    let (oldest_seconds, held, dead_letters) = match counts {
        Some((oldest, held, dead)) => (oldest, Some(held), Some(dead)),
        None => (None, None, None),
    };
    // The age of the backlog counts against this process only when it runs the dispatcher (a test or a tool
    // that does not deliver is not to blame for events it never meant to send); it is reported either way.
    let delivers_here = dispatcher != crate::metrics::JobHealth::Off;
    let degraded = matches!(
        dispatcher,
        crate::metrics::JobHealth::Stalled | crate::metrics::JobHealth::Failing
    ) || stale.is_err()
        || (delivers_here
            && stale
                .as_ref()
                .is_ok_and(|limit| oldest_seconds.is_some_and(|s| s > *limit)));
    OutboxHealth {
        dispatcher: dispatcher.as_str(),
        oldest_seconds,
        held,
        dead_letters,
        readable,
        degraded,
    }
}

#[cfg(test)]
mod serialization_tests {
    use super::*;

    struct Unserializable;

    impl serde::Serialize for Unserializable {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("secret detail"))
        }
    }

    /// QUAL-27: a value that cannot be serialized is a 500 with generic text, never a `200` carrying `null`.
    #[tokio::test]
    async fn an_unserializable_value_is_a_500_not_a_null_200() {
        let response = ok_json(Unserializable);
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let text = body_text(response).await;
        assert!(!text.contains("secret detail"), "{text}");
        assert!(text.contains("internal"), "{text}");
    }

    #[tokio::test]
    async fn a_serializable_value_is_a_200() {
        let response = ok_json(serde_json::json!({ "a": 1 }));
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response).await.contains("\"a\":1"));
    }

    /// FR-206: every kind of error is a problem, with the standard members and a machine-readable `code`.
    #[tokio::test]
    async fn an_error_is_an_rfc_9457_problem_with_a_code() {
        let response = error_to_response(Error::not_found("appointment 1"));
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers()[axum::http::header::CONTENT_TYPE],
            axa_problem::PROBLEM_JSON
        );
        let v: Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(v["type"], "about:blank");
        assert_eq!(v["title"], "Not Found");
        assert_eq!(v["status"], 404);
        assert_eq!(v["code"], "not_found");
        assert!(v["detail"].as_str().unwrap().contains("appointment 1"));
        assert!(
            v.get("success").is_none() && v.get("error").is_none(),
            "{v}"
        );
    }

    /// FR-206: what goes wrong inside stays inside; the client's text is the same as it was in the envelope.
    #[tokio::test]
    async fn a_problem_never_carries_internal_failure_text() {
        let response = error_to_response(Error::internal("password=hunter2 at 10.0.0.5"));
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let text = body_text(response).await;
        assert!(
            !text.contains("hunter2") && !text.contains("10.0.0.5"),
            "{text}"
        );
    }

    /// A successful body is still the envelope, and no longer carries an always-null `error`.
    #[tokio::test]
    async fn a_success_stays_in_the_envelope() {
        let v: Value = serde_json::from_str(&body_text(ok(serde_json::json!(1))).await).unwrap();
        assert_eq!(v, serde_json::json!({ "success": true, "data": 1 }));
    }

    async fn body_text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    /// Each kind of error has its own status, and a server-side one never shows its detail to the caller.
    #[tokio::test]
    async fn every_kind_of_error_has_its_status_and_server_faults_hide_their_detail() {
        let text = || "the secret detail".to_string();
        for (err, status) in [
            (
                Error::PreconditionRequired(text()),
                StatusCode::PRECONDITION_REQUIRED,
            ),
            (Error::Forbidden(text()), StatusCode::FORBIDDEN),
            (
                Error::Database(sqlx::Error::RowNotFound),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (Error::Search(text()), StatusCode::INTERNAL_SERVER_ERROR),
            (Error::Streaming(text()), StatusCode::INTERNAL_SERVER_ERROR),
            (
                Error::DeliveryRejected(text()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                Error::DeliveryDeferred {
                    message: text(),
                    retry_after_secs: Some(5),
                },
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (Error::Fhir(text()), StatusCode::BAD_REQUEST),
            (Error::Render(text()), StatusCode::INTERNAL_SERVER_ERROR),
            (Error::Config(text()), StatusCode::INTERNAL_SERVER_ERROR),
            (Error::Upstream(text()), StatusCode::SERVICE_UNAVAILABLE),
            (Error::Internal(text()), StatusCode::INTERNAL_SERVER_ERROR),
        ] {
            let response = error_to_response(err);
            assert_eq!(response.status(), status);
            if status.is_server_error() && status != StatusCode::SERVICE_UNAVAILABLE {
                let body = body_text(response).await;
                assert!(!body.contains("secret detail"), "{body}");
            }
        }
    }

    struct BadSerialize;
    impl serde::Serialize for BadSerialize {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("boom"))
        }
    }

    #[tokio::test]
    async fn serialization_failures_and_bad_outbox_stale_setting_return_safe_responses() {
        assert_eq!(
            ok_json(BadSerialize).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            ok_json_page(
                BadSerialize,
                crate::paging::PageMeta {
                    limit: 10,
                    returned: 0,
                    truncated: false,
                    next: None,
                },
            )
            .status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );

        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let state = AppState::new(
            pool,
            std::sync::Arc::new(crate::streaming::InMemoryEventPublisher::new()),
        );
        let _lock = crate::config::TEST_ENV_LOCK.lock().await;
        let prev = std::env::var("PAS_OUTBOX_STALE_SECONDS").ok();
        // SAFETY: unit test restores env var before returning.
        unsafe { std::env::set_var("PAS_OUTBOX_STALE_SECONDS", "not-a-number") };
        let h = outbox_health(&state, false).await;
        // SAFETY: restore.
        unsafe {
            match prev {
                Some(v) => std::env::set_var("PAS_OUTBOX_STALE_SECONDS", v),
                None => std::env::remove_var("PAS_OUTBOX_STALE_SECONDS"),
            }
        }
        assert!(h.degraded);
    }
}
