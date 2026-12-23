//! Outbound service clients.
//!
//! When patient-administration-system-frontend needs to *mutate* PAS data, it calls the PAS Axum
//! REST API (so audit + outbox stay in the system of record) rather than
//! writing to the shared database directly.

/// Install aws-lc-rs as the process's rustls provider, once: it offers the hybrid `X25519MLKEM768` first
/// (NFR-39). reqwest is built with `rustls-no-provider` and panics when a client is built with no provider
/// installed. The database connection is sqlx's own, on the same provider (`tls-rustls-aws-lc-rs`).
pub fn ensure_tls_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

pub mod acting;
pub mod pas_api;
pub mod person_api;

/// The headers that tie a call to the request it serves (AXA-6): the same `X-Request-Id`, so one
/// failing page can be followed through this service's logs and its peer's.
fn request_id() -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    axa::tracing::propagate(&mut headers);
    headers
}
