//! REST handlers for backfill offers (PILOT-8).
//!
//! The link endpoints are called by the UI's server for a patient who tapped a link in an offer message.
//! The token is the only thing in the URL and carries no personal data. A GET only reads.

use axa::extract::Path;
use axum::{extract::State, http::HeaderMap};
use uuid::Uuid;

use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::handlers::ok_json;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::db::repositories::audit::UserContext as RepoUserContext;

/// `GET /api/offer-links/{token}`: what the page may show. Read-only.
#[utoipa::path(
    get,
    path = "/api/offer-links/{token}",
    tag = "Offer links",
    params(("token" = String, Path, description = "Path parameter `token`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::backfill::OfferInfo>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_offer(State(state): State<AppState>, Path(token): Path<String>) -> HandlerResult {
    match state.backfill.info(&token).await {
        Ok(i) => ok_json(i),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/offer-links/{token}/{action}`: `accept` or `decline`, a deliberate tap.
#[utoipa::path(
    post,
    path = "/api/offer-links/{token}/{action}",
    tag = "Offer links",
    params(("token" = String, Path, description = "Path parameter `token`"), ("action" = String, Path, description = "Path parameter `action`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::backfill::OfferOutcome>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn post_offer_action(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((token, action)): Path<(String, String)>,
) -> HandlerResult {
    let uc = user_context_from_headers(&headers);
    // The audit trail names the link, not a person: the patient is anonymous until they sign in.
    let ctx = RepoUserContext {
        user_id: Some(format!(
            "offer-link:{}",
            crate::link_token::audit_tag(&token)
        )),
        user_ip: uc.user_ip,
        user_agent: uc.user_agent,
    };
    let r = match action.as_str() {
        "accept" => state.backfill.accept(&token, &ctx).await,
        "decline" => state.backfill.decline(&token, &ctx).await,
        _ => Err(Error::validation("action must be accept or decline")),
    };
    match r {
        Ok(o) => ok_json(o),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/slot-releases/{id}/offers`: who has been offered this slot and how each offer ended.
#[utoipa::path(
    get,
    path = "/api/slot-releases/{id}/offers",
    tag = "Slot releases",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::backfill::ReleaseOffer>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn release_offers(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match state.backfill.offers_for_release(id).await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/slot-releases/{id}/offer`: offer the slot to the next patient on standby now (a person
/// nudging the loop). Does nothing if an offer is already live or nobody is left.
#[utoipa::path(
    post,
    path = "/api/slot-releases/{id}/offer",
    tag = "Slot releases",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<OfferNow>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn offer_now(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match state.backfill.offer_and_notify(id).await {
        Ok(made) => ok_json(OfferNow { offered: made }),
        Err(e) => error_to_response(e),
    }
}

/// What `POST /api/slot-releases/{id}/offer` sends back: whether an offer was made now.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct OfferNow {
    pub offered: bool,
}
