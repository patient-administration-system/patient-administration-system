//! REST handlers for reply links (CAP-13) and the staff call list.
//!
//! The link endpoints are called by the UI's server for a patient who has tapped a link in a message. The
//! token is the only thing in the URL; it carries no personal data.

use crate::api::rest::extract::OptionalJson;
use axa::extract::{Json, Path};
use axum::{extract::State, http::HeaderMap};
use serde::Deserialize;
use uuid::Uuid;

use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::handlers::ok_json;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::db::repositories::audit::UserContext as RepoUserContext;
use crate::reply_links::LinkAction;

/// `GET /api/reply-links/{token}`: what the page may show. Read-only: opening a link never acts.
#[utoipa::path(
    get,
    path = "/api/reply-links/{token}",
    tag = "Reply links",
    params(("token" = String, Path, description = "Path parameter `token`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::reply_links::LinkInfo>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_link(State(state): State<AppState>, Path(token): Path<String>) -> HandlerResult {
    match state.reply_links.info(&token).await {
        Ok(i) => ok_json(i),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
pub struct ActBody {
    /// The second step of Cancel.
    #[serde(default)]
    pub confirmed: bool,
    /// With a confirmed cancel: why, if the patient said. Optional; never needed to cancel.
    #[serde(default)]
    pub barrier_code: Option<crate::models::appointment::BarrierCode>,
}

/// `POST /api/reply-links/{token}/{action}`: a deliberate tap. `action` is confirm, cancel, reschedule or
/// help. The first `cancel` answers `needs_confirmation`; send it again with `{"confirmed": true}`.
#[utoipa::path(
    post,
    path = "/api/reply-links/{token}/{action}",
    tag = "Reply links",
    params(("token" = String, Path, description = "Path parameter `token`"), ("action" = String, Path, description = "Path parameter `action`")),
    request_body = ActBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::reply_links::LinkOutcome>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn post_link_action(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((token, action)): Path<(String, String)>,
    OptionalJson(body): OptionalJson<ActBody>,
) -> HandlerResult {
    let Some(action) = LinkAction::parse(&action) else {
        return error_to_response(Error::validation(
            "action must be confirm, cancel, reschedule or help",
        ));
    };
    let uc = user_context_from_headers(&headers);
    // The audit trail names the link, not a person: the patient is anonymous until they sign in.
    let ctx = RepoUserContext {
        user_id: Some(format!(
            "reply-link:{}",
            crate::link_token::audit_tag(&token)
        )),
        user_ip: uc.user_ip,
        user_agent: uc.user_agent,
    };
    // RCA-DECL-1: an absent body is the empty request (every field is optional).
    let body = body.unwrap_or(Default::default());
    match state
        .reply_links
        .act_with(&token, action, body.confirmed, body.barrier_code, &ctx)
        .await
    {
        Ok(o) => ok_json(o),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ChooseBody {
    pub slot_id: Uuid,
}

/// `POST /api/reply-links/{token}/rebook`: the patient chose one of the times offered after Reschedule.
#[utoipa::path(
    post,
    path = "/api/reply-links/{token}/rebook",
    tag = "Reply links",
    params(("token" = String, Path, description = "Path parameter `token`")),
    request_body = ChooseBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::reply_links::LinkOutcome>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn post_link_rebook(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(token): Path<String>,
    Json(body): Json<ChooseBody>,
) -> HandlerResult {
    let uc = user_context_from_headers(&headers);
    let ctx = RepoUserContext {
        user_id: Some(format!(
            "reply-link:{}",
            crate::link_token::audit_tag(&token)
        )),
        user_ip: uc.user_ip,
        user_agent: uc.user_agent,
    };
    match state.reply_links.choose(&token, body.slot_id, &ctx).await {
        Ok(o) => ok_json(o),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/staff-call-tasks/open`: patients a person should phone (silent at the second touch, or asked
/// to reschedule), soonest appointment first.
#[utoipa::path(
    get,
    path = "/api/staff-call-tasks/open",
    tag = "Staff call tasks",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::communication::ladder::OpenCall>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn open_calls(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 200) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match state.ladder.open_calls(page.rows()).await {
        Ok(v) => crate::api::rest::handlers::ok_cursor_page(&page, v),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CallOutcomeBody {
    /// `reached`, `no_answer`, `declined_help` or `wrong_number`.
    #[schema(value_type = crate::communication::ladder::CallOutcome)]
    pub outcome: String,
}

/// `POST /api/staff-call-tasks/{id}/outcome`: record what happened on the call; it leaves the list.
#[utoipa::path(
    post,
    path = "/api/staff-call-tasks/{id}/outcome",
    tag = "Staff call tasks",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = CallOutcomeBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<CallHandled>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn call_outcome(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(b): Json<CallOutcomeBody>,
) -> HandlerResult {
    let uc = user_context_from_headers(&headers);
    match state
        .ladder
        .complete_call(id, &b.outcome, uc.user_id.as_deref())
        .await
    {
        Ok(true) => ok_json(CallHandled { handled: true }),
        Ok(false) => error_to_response(Error::not_found("no open call task with that id")),
        Err(e) => error_to_response(e),
    }
}

/// What `POST /api/staff-call-tasks/{id}/outcome` sends back once the call is recorded.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct CallHandled {
    pub handled: bool,
}
