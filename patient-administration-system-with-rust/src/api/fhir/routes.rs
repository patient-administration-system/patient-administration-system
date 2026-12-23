//! FHIR R5 router: the route table for the handlers in `handlers.rs`.

use axum::{
    Router,
    http::{
        HeaderValue, StatusCode,
        header::{CONTENT_LENGTH, CONTENT_TYPE},
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};

use crate::api::rest::AppState;

/// FHIR media type for R5 JSON (`fhirVersion` is optional in the specification; sent so a client can tell the
/// release without reading the body).
pub const R5_CONTENT_TYPE: &str = "application/fhir+json; fhirVersion=5.0";

/// The same for the R4 routes.
const R4_CONTENT_TYPE: &str = "application/fhir+json; fhirVersion=4.0";

/// The handlers answer with `Json(..)`, which is `application/json`. FHIR servers answer `application/fhir+json`
/// (QUAL-39). The R4 routes set their own type and are left alone, as are non-JSON replies.
///
/// A refusal made before the handler ran is made an `OperationOutcome` here (NFR-18, FND-91): Axum's own (an id that is
/// not one, a body that is not JSON) is plain text that quotes the request and names types of this program, and a
/// middleware's is a REST problem.
async fn fhir_media_type(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let r4 = req.uri().path().starts_with("/fhir/r4/");
    let mut res = next.run(req).await;
    let refusal = res.status().is_client_error() || res.status().is_server_error();
    let kind = res.headers().get(CONTENT_TYPE).map(|v| v.as_bytes());
    if refusal
        && !kind
            .is_some_and(|k| k.starts_with(b"application/fhir+json") || k == b"application/json")
    {
        return as_outcome(res, r4).await;
    }
    if !r4
        && res
            .headers()
            .get(CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
    {
        res.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(R5_CONTENT_TYPE));
    }
    res
}

/// The longest refusal that is read again to be put into an `OperationOutcome`.
const MAX_REFUSAL: usize = 64 * 1024;

/// A refusal as an `OperationOutcome`, with its status and its other headers (`Allow`, `Retry-After`). The `detail` of a
/// problem is written for the caller and is kept; any other text is not.
async fn as_outcome(res: Response, r4: bool) -> Response {
    let (mut parts, body) = res.into_parts();
    let is_problem = parts
        .headers
        .get(CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"application/problem+json"));
    let detail = match axum::body::to_bytes(body, MAX_REFUSAL).await {
        Ok(bytes) if is_problem => serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|p| p.get("detail")?.as_str().map(str::to_owned)),
        _ => None,
    };
    let (code, text) = match parts.status {
        StatusCode::NOT_FOUND => ("not-found", "there is nothing at this address"),
        StatusCode::METHOD_NOT_ALLOWED => {
            ("not-supported", "this address does not take this method")
        }
        StatusCode::PAYLOAD_TOO_LARGE => ("too-long", "the body is too large"),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => (
            "invalid",
            "the body must be sent as application/fhir+json or application/json",
        ),
        StatusCode::CONFLICT => ("conflict", "the request conflicts with another"),
        StatusCode::TOO_MANY_REQUESTS => ("throttled", "too many requests"),
        s if s.is_server_error() => ("exception", "the request could not be completed"),
        _ => (
            "invalid",
            "the id, a search parameter or the body could not be read",
        ),
    };
    let text = detail.unwrap_or_else(|| text.to_owned());
    let outcome = axum::Json(super::operation_outcome::error(code, text)).into_response();
    let kind = if r4 { R4_CONTENT_TYPE } else { R5_CONTENT_TYPE };
    parts.headers.remove(CONTENT_LENGTH);
    parts
        .headers
        .insert(CONTENT_TYPE, HeaderValue::from_static(kind));
    Response::from_parts(parts, outcome.into_body())
}

/// Build the FHIR R5 sub-router and attach the shared [`AppState`].
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/fhir", post(super::handlers::post_bundle))
        // What the server supports; `capability::SUPPORTED` lists every route below (NEW-21).
        .route("/fhir/metadata", get(super::handlers::metadata))
        .route(
            "/fhir/Patient",
            post(super::handlers::create_patient).get(super::handlers::list_patients),
        )
        .route(
            "/fhir/Patient/{id}",
            get(super::handlers::get_patient)
                .put(super::handlers::update_patient)
                .delete(super::handlers::delete_patient),
        )
        .route("/fhir/Encounter", get(super::handlers::search_encounters))
        .route("/fhir/Encounter/{id}", get(super::handlers::get_encounter))
        .route(
            "/fhir/Appointment",
            get(super::handlers::search_appointments),
        )
        .route(
            "/fhir/Appointment/{id}",
            get(super::handlers::get_appointment),
        )
        .route(
            "/fhir/Practitioner",
            post(super::handlers::create_practitioner),
        )
        .route(
            "/fhir/Practitioner/{id}",
            get(super::handlers::get_practitioner)
                .put(super::handlers::update_practitioner)
                .delete(super::handlers::delete_practitioner),
        )
        .route("/fhir/Schedule", post(super::handlers::create_schedule))
        .route(
            "/fhir/Schedule/{id}",
            get(super::handlers::get_schedule)
                .put(super::handlers::update_schedule)
                .delete(super::handlers::delete_schedule),
        )
        .route("/fhir/Slot", post(super::handlers::create_slot))
        .route(
            "/fhir/Slot/{id}",
            get(super::handlers::get_slot)
                .put(super::handlers::update_slot)
                .delete(super::handlers::delete_slot),
        )
        .route("/fhir/Location/{id}", get(super::handlers::get_location))
        .route("/fhir/Flag", get(super::handlers::search_flags))
        .route(
            "/fhir/SubscriptionTopic",
            get(super::handlers::search_subscription_topics),
        )
        .route(
            "/fhir/Subscription",
            get(super::handlers::search_subscriptions),
        )
        // FHIR Bulk Data export (OEMR-7): queued, encrypted, expiring.
        .route("/fhir/$export", get(super::bulk::kick_off))
        .route(
            "/fhir/$export-status/{id}",
            get(super::bulk::status).delete(super::bulk::cancel),
        )
        .route("/fhir/$export-file/{id}/{seq}", get(super::bulk::file))
        // IHE ITI Scheduling is FHIR R4: its own prefix and CapabilityStatement (NEW-10).
        .route("/fhir/r4/metadata", get(super::ihe_scheduling::metadata))
        .route(
            "/fhir/r4/Appointment/$find",
            post(super::ihe_scheduling::find),
        )
        .route(
            "/fhir/r4/Appointment/$hold",
            post(super::ihe_scheduling::hold),
        )
        .route(
            "/fhir/r4/Appointment/$book",
            post(super::ihe_scheduling::book),
        )
        .route("/fhir/r4/Appointment/{id}", get(super::r4::get_appointment))
        .route("/fhir/r4/Encounter/{id}", get(super::r4::get_encounter))
        .route(
            "/fhir/r4/ServiceRequest/{id}",
            get(super::r4::get_service_request),
        )
        .route(
            "/fhir/Observation",
            get(super::handlers::search_observations),
        )
        .route("/fhir/Coverage", get(super::handlers::search_coverages))
        .route("/fhir/Coverage/{id}", get(super::handlers::get_coverage))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::api::rest::read_audit::read_audit_middleware,
        ))
        // HUB-8: `$book`, `$hold` and a transaction Bundle with an `Idempotency-Key` are done once.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::api::rest::idempotency::idempotency_middleware,
        ))
        // TSC-12: the same change sent too often is refused.
        .layer(axum::middleware::from_fn(
            crate::api::rest::loop_guard::loop_guard_middleware,
        ))
        // NFR-41: with no time zone set, a write that carries a time is refused.
        .layer(axum::middleware::from_fn(
            crate::api::rest::time_zone_guard::time_zone_guard_middleware,
        ))
        .layer(axum::middleware::from_fn(
            crate::api::rest::received_at::received_at_middleware,
        ))
        .layer(axum::middleware::from_fn(fhir_media_type))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The outcome made of a refusal with `status`: its content type, its code and its text.
    async fn outcome(status: StatusCode, r4: bool) -> (String, String, String) {
        let refusal = (status, "Failed to parse `Slot` at line 1").into_response();
        let made = as_outcome(refusal, r4).await;
        assert_eq!(made.status(), status);
        let kind = made.headers()[CONTENT_TYPE].to_str().unwrap().to_string();
        let body = axum::body::to_bytes(made.into_body(), MAX_REFUSAL)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let issue = &body["issue"][0];
        let code = issue["code"].as_str().unwrap().to_string();
        (kind, code, body.to_string())
    }

    #[tokio::test]
    async fn each_refusal_has_its_fhir_code_and_never_the_text_of_the_program() {
        for (status, code) in [
            (404, "not-found"),
            (405, "not-supported"),
            (413, "too-long"),
            (415, "invalid"),
            (409, "conflict"),
            (429, "throttled"),
            (503, "exception"),
            (400, "invalid"),
        ] {
            let status = StatusCode::from_u16(status).unwrap();
            for (r4, kind) in [(true, R4_CONTENT_TYPE), (false, R5_CONTENT_TYPE)] {
                let (got_kind, got, body) = outcome(status, r4).await;
                assert_eq!((got_kind.as_str(), got.as_str()), (kind, code), "{status}");
                assert!(!body.contains("Slot"), "{status}: {body}");
            }
        }
    }
}
