//! observability
//!
//! Tracing initialization for the Patient Administration System.
//!
//! [`init`] configures the global [`tracing`] subscriber from a `RUST_LOG`-
//! style filter string. The fmt layer (local stdout in human-readable form)
//! is always present.
//!
//! Additionally, when `OTLP_ENDPOINT` is set, a second layer is wired
//! (v0.7.0):
//!
//! - **OpenTelemetry layer** — every `tracing` span is bridged into an OTel
//!   `Tracer` backed by an OTLP exporter (HTTP/protobuf transport via
//!   reqwest, no tonic). Service name comes from `OTEL_SERVICE_NAME`
//!   (default `pas-axum`). The tracer provider uses the tokio runtime,
//!   so span export does not block the request path.
//!
//! Setup failures (bad endpoint, network unreachable at start, etc.) are
//! logged at `warn!` and the function falls back to fmt-only — never fatal
//! at startup. The shipped service must always come up; observability is
//! a best-effort cross-cutting concern.

use crate::Result;
use crate::config::Config;
use opentelemetry::global;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{Protocol, WithExportConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};

/// Initialize the global tracing subscriber.
///
/// `cfg.rust_log` is parsed as an [`EnvFilter`] directive (e.g. `info`,
/// `pas=debug,sqlx=warn`). If the directive fails to parse, the
/// subscriber falls back to `info`.
///
/// When `cfg.otlp_endpoint` is `Some(url)` and the OTLP exporter sets up
/// successfully, a `tracing_opentelemetry` layer is installed alongside
/// the fmt layer; spans land in the configured collector. On any setup
/// failure (parse error, exporter build error, etc.), the function logs
/// a warning and continues with the fmt layer only.
///
/// Subsequent calls are no-ops: `try_init` returns an error when a
/// global subscriber is already installed and we swallow it intentionally
/// so the function is safe to call from tests and from `main`.
pub fn init(cfg: &Config) -> Result<()> {
    // The OTLP exporter builds a reqwest client.
    crate::tls::ensure_provider();
    let filter = EnvFilter::try_new(&cfg.rust_log).unwrap_or_else(|_| EnvFilter::new("info"));
    let fmt_layer = fmt::layer();

    match cfg.otlp_endpoint.as_deref() {
        Some(endpoint) => match build_otlp_layer(endpoint, &cfg.otel_service_name) {
            Ok(otel_layer) => {
                let _ = tracing_subscriber::registry()
                    .with(filter)
                    .with(fmt_layer)
                    .with(otel_layer)
                    .try_init();
                tracing::info!(
                    "OpenTelemetry OTLP exporter wired: endpoint={endpoint}, \
                     service.name={}",
                    cfg.otel_service_name
                );
            }
            Err(e) => {
                let _ = tracing_subscriber::registry()
                    .with(filter)
                    .with(fmt_layer)
                    .try_init();
                tracing::warn!(
                    "OpenTelemetry OTLP setup failed (endpoint={endpoint}): {e}. \
                     Falling back to fmt-only tracing."
                );
            }
        },
        None => {
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(fmt_layer)
                .try_init();
        }
    }
    Ok(())
}

/// Build the OTel `tracing` layer backed by an OTLP HTTP/protobuf
/// exporter.
///
/// Returns `Err` (with a human diagnostic) if the exporter cannot be
/// constructed — for example because `endpoint` is malformed or the HTTP
/// client init fails. Network failures at *send* time do not surface
/// here; the OTel SDK silently drops spans when the collector is
/// unreachable.
///
/// The return type is `impl Layer<S>` so the caller can compose it onto
/// any subscriber chain — pinning a concrete `S` (e.g. `Registry`) would
/// reject the `Layered<EnvFilter, Registry>` chain that `init` builds.
fn build_otlp_layer<S>(
    endpoint: &str,
    service_name: &str,
) -> std::result::Result<impl tracing_subscriber::Layer<S>, String>
where
    S: tracing::Subscriber + for<'span> tracing_subscriber::registry::LookupSpan<'span>,
{
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(endpoint)
        .with_protocol(Protocol::HttpBinary)
        .build()
        .map_err(|e| format!("build OTLP exporter: {e}"))?;
    let resource = Resource::builder()
        .with_service_name(service_name.to_string())
        .build();
    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(resource)
        .build();
    let tracer = provider.tracer(service_name.to_string());
    // Install the provider globally so downstream `global::tracer(...)` calls
    // hit the same exporter chain.
    global::set_tracer_provider(provider);
    Ok(tracing_opentelemetry::layer().with_tracer(tracer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_for_test(otlp: Option<&str>) -> Config {
        Config {
            database_url: "postgres://test".into(),
            server_host: "0.0.0.0".into(),
            server_port: 8080,
            rust_log: "info".into(),
            otlp_endpoint: otlp.map(String::from),
            otel_service_name: "pas-axum-test".into(),
            api_token: None,
            cors_origins: vec![],
            hl7v2_mllp_bind: None,
            hl7v2_outbound_peer: None,
            pas_outbox_max_retries: 10,
            pas_sms_provider: "none".into(),
            pas_rate_limit_rpm: 600,
            lockout_client_address_after_count: 0,
            pas_webhook_url: None,
            pas_webhook_secret: None,
            pas_webhook_timeout_secs: 10,
            person_service_url: None,
            person_service_token: None,
            worker_service_url: None,
            worker_service_token: None,
            upstream_timeout_secs: 10,
        }
    }

    #[test]
    fn test_init_without_otlp_returns_ok() {
        // Without OTLP_ENDPOINT, init does only fmt-layer setup. Safe to
        // call repeatedly — try_init's Err is swallowed.
        let cfg = cfg_for_test(None);
        assert!(init(&cfg).is_ok());
        assert!(init(&cfg).is_ok(), "second call must also succeed");
    }

    #[tokio::test]
    async fn test_init_with_otlp_endpoint_does_not_panic() {
        // The reqwest-backed exporter wants a tokio runtime to build, so this
        // test must run under `#[tokio::test]`. We hand it a syntactically-
        // valid URL — the exporter constructs cleanly even though the
        // collector at that address may not be running. We only care that
        // init returns Ok and doesn't poison the global subscriber.
        let cfg = cfg_for_test(Some("http://127.0.0.1:4318/v1/traces"));
        assert!(init(&cfg).is_ok());
    }
}

// ─── Request telemetry (QUAL-16) ────────────────────────────────────────────────────────────────────────

/// The header that carries a request's id. A caller may send one (a proxy usually does); otherwise the server
/// makes one. It is echoed in the response and is on every log line the request produces, so one complaint
/// ("it failed at 10:42") can be followed through the logs.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// A path with the secrets taken out: a segment that is a long run of hex digits and dashes (a reply link's
/// token, a UUID) is replaced by `{id}`. Logs must not hold a token that still works.
pub fn redact_path(path: &str) -> String {
    path.split('/')
        .map(|seg| {
            let id_like = seg.len() >= 24 && seg.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
            if id_like { "{id}" } else { seg }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Wrap the router in the telemetry layers: a request id (made if the caller sent none, echoed in the
/// response), a trace span per request carrying that id and the redacted path, and the request counters
/// behind `GET /api/admin/metrics`.
pub fn with_request_telemetry(app: axum::Router) -> axum::Router {
    use axum::http::{HeaderName, Request};
    use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
    use tower_http::trace::TraceLayer;

    let header = HeaderName::from_static(REQUEST_ID_HEADER);
    let trace = TraceLayer::new_for_http().make_span_with(|req: &Request<_>| {
        let request_id = req
            .headers()
            .get(REQUEST_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-");
        tracing::info_span!(
            "http",
            method = %req.method(),
            path = %redact_path(req.uri().path()),
            request_id = %request_id,
        )
    });
    // Layers added later are outer: the id is set first, then the span reads it, then it is copied to the
    // response, and the counters see the final status.
    app.layer(axum::middleware::from_fn(count_request))
        .layer(PropagateRequestIdLayer::new(header.clone()))
        .layer(trace)
        .layer(SetRequestIdLayer::new(header, MakeRequestUuid))
}

async fn count_request(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let started = std::time::Instant::now();
    let resp = next.run(req).await;
    crate::metrics::http_finished(
        resp.status().as_u16(),
        u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
    );
    resp
}

#[cfg(test)]
mod request_tests {
    use super::*;

    #[test]
    fn tokens_and_ids_in_a_path_are_redacted_but_names_are_not() {
        let token = "a".repeat(64);
        assert_eq!(
            redact_path(&format!("/api/reply-links/{token}/cancel")),
            "/api/reply-links/{id}/cancel"
        );
        assert_eq!(
            redact_path("/api/appointments/7c9e6679-7425-40de-944b-e07fc1f90ae7/cancel"),
            "/api/appointments/{id}/cancel"
        );
        assert_eq!(
            redact_path("/api/referrals/triage"),
            "/api/referrals/triage"
        );
        assert_eq!(redact_path("/"), "/");
    }

    #[tokio::test]
    async fn init_with_otlp_endpoint_succeeds_or_falls_back_cleanly() {
        let mut cfg = Config {
            database_url: "postgres://u:p@localhost/db".into(),
            server_host: "127.0.0.1".into(),
            server_port: 8080,
            rust_log: "info".into(),
            api_token: None,
            cors_origins: vec![],
            pas_outbox_max_retries: 5,
            pas_sms_provider: "none".into(),
            pas_webhook_url: None,
            pas_webhook_secret: None,
            pas_webhook_timeout_secs: 5,
            hl7v2_mllp_bind: None,
            hl7v2_outbound_peer: None,
            otlp_endpoint: Some("http://127.0.0.1:4318/v1/traces".into()),
            otel_service_name: "pas-test".into(),
            pas_rate_limit_rpm: 0,
            lockout_client_address_after_count: 0,
            person_service_url: None,
            person_service_token: None,
            worker_service_url: None,
            worker_service_token: None,
            upstream_timeout_secs: 5,
        };
        init(&cfg).expect("init with otlp endpoint");
        cfg.otlp_endpoint = None;
        init(&cfg).expect("init without otlp endpoint");

        // Exercise the tracing::info! and Err fallback paths with an active INFO subscriber.
        let sub = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_test_writer()
            .finish();
        let _guard = tracing::subscriber::set_default(sub);
        cfg.otlp_endpoint = Some("http://127.0.0.1:4318/v1/traces".into());
        init(&cfg).expect("init with active INFO subscriber");
        cfg.otlp_endpoint = Some("not a valid :::// url".into());
        init(&cfg).expect("init falls back cleanly on invalid endpoint");
    }
}
