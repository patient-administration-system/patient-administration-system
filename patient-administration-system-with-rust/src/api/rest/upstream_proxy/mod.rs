//! REST proxy handlers for the v0.44.0 Option C identity + workforce
//! delegation.
//!
//! Every `/api/patients/*` route here proxies to `person-service` via
//! [`crate::upstream::PersonClient`]. Every `/api/practitioners/*`
//! route proxies to `worker-service` via
//! [`crate::upstream::WorkerClient`]. Inbound merge webhooks land at
//! `/api/upstream/{person,worker}-merged` and propagate the upstream's
//! merge decision into PAS-owned FK columns.
//!
//! ## Wire-shape note
//!
//! This is a **transparent proxy**: the upstream's `Person` / `Worker` JSON shape is forwarded under the
//! PAS `ApiResponse` envelope verbatim. Callers see whatever `person-service` returns. This is a
//! deliberate trade-off of keeping identity upstream — see `spec.md` §4.0 wire-shape note.
//!
//! ## User context
//!
//! Every outbound upstream call attaches `X-User-Id` / `X-User-Ip` /
//! `X-User-Agent` headers extracted from the inbound request, so the
//! upstream's audit log credits the original PAS-side caller. Headers
//! that are absent from the inbound request are not attached.

use axa::extract::{Json, Path, Query};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::api::rest::handlers::{ok, ok_json, ok_page};
use crate::db::repositories::admission::AdmissionRepository;
use crate::upstream::{
    MergeOutcome, PersonClient, PersonCreate, UserContext, WorkerClient, WorkerCreate,
};

mod patients;
mod practitioners;
mod webhooks;
pub use patients::*;
pub use practitioners::*;
pub use webhooks::*;

// ─── User-context extractor ─────────────────────────────────────────────

/// Build an upstream [`UserContext`] from inbound `X-User-*` headers.
/// Every header is optional; missing headers leave the corresponding
/// field as `None`. An `X-User-Ip` that is not an IP address is left out too (NFR-44): the audit log and the
/// upstream services get an address or nothing, in every authentication mode.
pub fn user_context_from_headers(headers: &HeaderMap) -> UserContext {
    let take = |name: &str| -> Option<String> {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(std::string::ToString::to_string)
    };
    UserContext {
        // With per-user tokens the middleware always sets `x-user-id` from the verified token. In the shared-token
        // and trusted-caller modes a service such as the UI's server names the person it acts for in
        // `x-on-behalf-of` and no `x-user-id`: without this, every change made through the UI was recorded with no
        // actor, and an action that needs one (FR-248's pause) was refused.
        user_id: take("x-user-id")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                take(crate::api::rest::user_auth::ON_BEHALF_OF).filter(|s| !s.trim().is_empty())
            }),
        user_ip: take("x-user-ip")
            .and_then(|v| v.trim().parse::<std::net::IpAddr>().ok())
            .map(|ip| ip.to_string()),
        user_agent: take("x-user-agent"),
    }
}

// ─── Shared helpers ─────────────────────────────────────────────────────

fn need_person_client(state: &AppState) -> Result<&dyn PersonClient, Error> {
    state
        .person_client
        .as_deref()
        .ok_or_else(|| Error::upstream("PERSON_SERVICE_URL unset; identity proxy disabled"))
}

fn need_worker_client(state: &AppState) -> Result<&dyn WorkerClient, Error> {
    state
        .worker_client
        .as_deref()
        .ok_or_else(|| Error::upstream("WORKER_SERVICE_URL unset; workforce proxy disabled"))
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    pub q: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

fn default_limit() -> u32 {
    20
}

// ─── /api/patients/* (proxy person-service) ────────────────────────

// ─── /api/patients/export.{json,xml,tsv,csv} + /api/patients/import ────
//
// Bulk interchange. The PAS does not own patient rows, so
// every bulk export/import becomes a transparent passthrough to
// `person-service`. We do NOT wrap the body in the PAS `ApiResponse`
// envelope here — callers feeding the output into their own tooling
// (CSV → Excel, XML → integration engine, etc.) want the raw bytes
// with the upstream's content-type.

// ─── /api/practitioners/* (proxy worker-service) ───────────────────

// ─── Inbound merge webhooks ─────────────────────────────────────────────

// ─── Unit tests for the small helpers ───────────────────────────────────

#[cfg(test)]
mod tests {
    #[test]
    fn the_person_a_trusted_service_acts_for_is_the_actor_when_it_names_no_user() {
        use axum::http::{HeaderMap, HeaderValue};
        let mut h = HeaderMap::new();
        h.insert("x-on-behalf-of", HeaderValue::from_static("admin-1"));
        assert_eq!(
            super::user_context_from_headers(&h).user_id.as_deref(),
            Some("admin-1")
        );
        // An X-User-Id (set from the verified token when there is one) wins.
        h.insert(
            "x-user-id",
            HeaderValue::from_static("svc:pas-ui for admin-1"),
        );
        assert_eq!(
            super::user_context_from_headers(&h).user_id.as_deref(),
            Some("svc:pas-ui for admin-1")
        );
        // Blank names are no name.
        let mut blank = HeaderMap::new();
        blank.insert("x-user-id", HeaderValue::from_static(" "));
        blank.insert("x-on-behalf-of", HeaderValue::from_static(""));
        assert_eq!(super::user_context_from_headers(&blank).user_id, None);
    }

    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn test_user_context_extracts_present_headers() {
        let mut headers = HeaderMap::new();
        headers.insert("x-user-id", HeaderValue::from_static("alice"));
        headers.insert("x-user-ip", HeaderValue::from_static("10.0.0.1"));
        headers.insert("x-user-agent", HeaderValue::from_static("curl/8"));
        let ctx = user_context_from_headers(&headers);
        assert_eq!(ctx.user_id.as_deref(), Some("alice"));
        assert_eq!(ctx.user_ip.as_deref(), Some("10.0.0.1"));
        assert_eq!(ctx.user_agent.as_deref(), Some("curl/8"));
    }

    /// NFR-44: an address that is not one is left out, whoever sent it.
    #[test]
    fn test_user_context_drops_an_address_that_is_not_one() {
        for bad in [
            "10.0.0.1, 10.0.0.2",
            "unknown",
            "'; drop table audit_log",
            "",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert("x-user-ip", HeaderValue::from_str(bad).unwrap());
            assert!(
                user_context_from_headers(&headers).user_ip.is_none(),
                "{bad}"
            );
        }
        let mut headers = HeaderMap::new();
        headers.insert("x-user-ip", HeaderValue::from_static(" 2001:DB8::1 "));
        assert_eq!(
            user_context_from_headers(&headers).user_ip.as_deref(),
            Some("2001:db8::1")
        );
    }

    #[test]
    fn test_user_context_missing_headers_are_none() {
        let ctx = user_context_from_headers(&HeaderMap::new());
        assert!(ctx.user_id.is_none());
        assert!(ctx.user_ip.is_none());
        assert!(ctx.user_agent.is_none());
    }

    #[test]
    fn test_hex_decode_lowercase() {
        assert_eq!(hex_decode("abcd"), Some(vec![0xab, 0xcd]));
    }

    #[test]
    fn test_hex_decode_uppercase() {
        assert_eq!(hex_decode("ABCD"), Some(vec![0xab, 0xcd]));
    }

    #[test]
    fn test_hex_decode_odd_length_rejected() {
        assert_eq!(hex_decode("abc"), None);
    }

    #[test]
    fn test_hex_decode_non_hex_char_rejected() {
        assert_eq!(hex_decode("zzzz"), None);
    }

    #[test]
    fn test_verify_hmac_accepts_correct_signature() {
        use hmac::{Hmac, KeyInit, Mac};
        use sha2::Sha256;
        let secret = b"my-secret";
        let body = b"hello world";
        let mut mac = <Hmac<Sha256>>::new_from_slice(secret).unwrap();
        mac.update(body);
        let sig = format!(
            "sha256={}",
            mac.finalize()
                .into_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert!(verify_hmac(secret, body, &sig).is_ok());
    }

    #[test]
    fn test_verify_hmac_rejects_wrong_secret() {
        use hmac::{Hmac, KeyInit, Mac};
        use sha2::Sha256;
        let mut mac = <Hmac<Sha256>>::new_from_slice(b"other").unwrap();
        mac.update(b"hello world");
        let sig = format!(
            "sha256={}",
            mac.finalize()
                .into_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert!(verify_hmac(b"my-secret", b"hello world", &sig).is_err());
    }

    #[test]
    fn test_verify_hmac_rejects_missing_prefix() {
        assert!(verify_hmac(b"k", b"v", "abcd").is_err());
    }
}
