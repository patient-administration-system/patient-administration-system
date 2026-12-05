//! Minimal bearer-token middleware for the REST API.
//!
//! When an API token is configured, every request to `/api/*` must include
//! `Authorization: Bearer <token>` with a matching value. The `/api/health`
//! endpoint is exempt so liveness probes work without credentials.
//!
//! When no token is configured, the middleware is a no-op and the API runs
//! in trusted-caller mode (header-only user context). This matches the v0.1
//! posture documented in `plan.md`.

use axum::{
    extract::Request,
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

/// Required token, supplied at construction time. Cloned into the middleware
/// closure so it can be checked per-request.
#[derive(Clone)]
pub struct RequireBearerToken {
    expected: String,
}

impl RequireBearerToken {
    pub fn new(expected: impl Into<String>) -> Self {
        Self {
            expected: expected.into(),
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Axum 0.7 `from_fn_with_state`-compatible middleware function.
pub async fn require_bearer(
    state: axum::extract::State<RequireBearerToken>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path == "/api/health" {
        return next.run(req).await;
    }
    let supplied = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, tok)| tok.trim());
    match supplied {
        Some(t) if constant_time_eq(t.as_bytes(), state.0.expected.as_bytes()) => {
            next.run(req).await
        }
        _ => crate::api::problem(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid bearer token",
        )
        .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_require_bearer_token_construct() {
        let r = RequireBearerToken::new("abc");
        assert_eq!(r.expected, "abc");
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}
