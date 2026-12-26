//! config
//!
//! Environment-driven configuration for the Patient Administration System.
//!
//! [`Config::from_env`] reads runtime parameters from process environment
//! variables. `DATABASE_URL` is required; all other values have sensible
//! defaults so a development binary can boot with a single env var set.

pub mod env;

use crate::{Error, Result};

/// The variable that sets [`Config::lockout_client_address_after_count`].
pub const LOCKOUT_VAR: &str = "LOCKOUT_CLIENT_ADDRESS_AFTER_COUNT";
/// Its old name, read only when [`LOCKOUT_VAR`] is not set. The server warns at start-up when it is set.
pub const OLD_LOCKOUT_VAR: &str = "PAS_AUTH_LOCKOUT_FAILURES";

/// Runtime configuration values for the PAS.
#[derive(Clone)]
pub struct Config {
    /// PostgreSQL connection URL (e.g. `postgres://user:pass@host:5432/dbname`).
    /// Required — `from_env` returns an error if it is unset.
    pub database_url: String,
    /// Host/IP the HTTP server binds to. Defaults to `0.0.0.0`.
    pub server_host: String,
    /// TCP port the HTTP server binds to. Defaults to `8080`.
    pub server_port: u16,
    /// `RUST_LOG`-style filter for the tracing subscriber. Defaults to `info`.
    pub rust_log: String,
    /// Optional OTLP collector endpoint for OpenTelemetry export.
    /// `None` when the env var is unset — OTLP export is then disabled
    /// (only the fmt layer is wired). When set, `observability::init`
    /// builds an OTLP HTTP/protobuf exporter pointed at this URL and
    /// installs a `tracing_opentelemetry` layer alongside fmt.
    pub otlp_endpoint: Option<String>,
    /// `service.name` resource attribute attached to every exported span.
    /// Defaults to `pas-axum`. Override via `OTEL_SERVICE_NAME` when you
    /// need to disambiguate replicas / environments in the collector.
    pub otel_service_name: String,
    /// Optional API bearer token. When set, requests to `/api/*` must
    /// present `Authorization: Bearer <token>` matching this value. When
    /// `None`, the API runs in trusted-caller mode (any request is allowed).
    pub api_token: Option<String>,
    /// Comma-separated list of allowed CORS origins. When empty, CORS is
    /// permissive (any origin). Otherwise the layer mirrors only the listed
    /// origins.
    pub cors_origins: Vec<String>,
    /// Optional `host:port` bind address for the MLLP TCP listener. When
    /// set, the server spawns an additional listener that accepts MLLP-framed
    /// HL7 v2 messages and dispatches them through the same handler logic
    /// as `POST /api/hl7/v2/...`. Conventional MLLP port is 2575.
    pub hl7v2_mllp_bind: Option<String>,
    /// Optional `host:port` of a downstream MLLP receiver. When set, the
    /// outbox dispatcher emits ADT^A01/A02/A03 to this peer for the
    /// corresponding `EncounterAdmitted`/`Transferred`/`Discharged` events.
    pub hl7v2_outbound_peer: Option<String>,
    /// Per-event retry budget for the outbox dispatcher (v0.5). After the
    /// N-th consecutive failed publish the row is moved to
    /// `outbox_dead_letters` and stops being retried. Defaults to
    /// [`crate::streaming::dispatcher::DEFAULT_MAX_RETRIES`] (10). Set
    /// `PAS_OUTBOX_MAX_RETRIES=0` to disable dead-lettering (retry forever).
    pub pas_outbox_max_retries: u32,
    /// SMS provider selector (v0.8). Recognized values: `"none"` (the
    /// default — install [`crate::communication::NoopSmsProvider`], SMS
    /// auto-send is disabled, letters with `channel = Sms` stay
    /// `Pending`); `"log"` (install [`crate::communication::LogSmsProvider`]
    /// — every outbound message is logged at `tracing::info!(target =
    /// "pas::sms")` and the letter is flipped to `Sent`). Read from
    /// `PAS_SMS_PROVIDER`. Unknown values fall back to `"none"` with a
    /// startup `warn!`.
    pub pas_sms_provider: String,
    /// Requests per client address in each minute (see [`crate::api::rest::rate_limit`]). `0` turns the
    /// limit off, for a load balancer that limits for itself. Default `600`. Read from `PAS_RATE_LIMIT_RPM`.
    pub pas_rate_limit_rpm: u32,
    /// `401`s per client address in 15 minutes before it is refused until they end. `0`, the default, turns
    /// the lockout off, because the UI servers call for all their users from one address. Read from
    /// `LOCKOUT_CLIENT_ADDRESS_AFTER_COUNT`, or, when that is not set, from its old name
    /// [`OLD_LOCKOUT_VAR`].
    pub lockout_client_address_after_count: u32,
    /// Outbox webhook destination URL (v0.14). When set,
    /// [`crate::streaming::WebhookEventPublisher`] POSTs every outbox
    /// event to this URL as `application/json`. When unset, no webhook
    /// fan-out happens. Composes with `hl7v2_outbound_peer` via
    /// [`crate::streaming::CompositePublisher`] when both are set. Read
    /// from `PAS_WEBHOOK_URL`.
    pub pas_webhook_url: Option<String>,
    /// Optional HMAC-SHA256 secret for the webhook publisher (v0.14).
    /// When set, every request carries `X-PAS-Signature-V1: t=<unix seconds>,v1=<hex>`, signing the
    /// timestamp with the raw body (TSC-13), and for one release the older body-only `X-PAS-Signature:
    /// sha256=<hex>`. Receivers MUST verify V1 in constant time and refuse a stale timestamp. Read from
    /// `PAS_WEBHOOK_SECRET`.
    pub pas_webhook_secret: Option<String>,
    /// Webhook request timeout in seconds (v0.14). Keep strictly
    /// shorter than the dispatcher poll interval (2 s base) for
    /// responsive retries; default `10`. Read from
    /// `PAS_WEBHOOK_TIMEOUT_SECS`. Ignored when `pas_webhook_url` is
    /// `None`.
    pub pas_webhook_timeout_secs: u64,
    /// Base URL of the upstream `person-service`. When `None` the PAS does not attach a
    /// [`crate::upstream::PersonClient`] to the AppState, and the proxy handlers return
    /// `503 + UPSTREAM_UNAVAILABLE` for any identity-bearing request. Read from `PERSON_SERVICE_URL`.
    pub person_service_url: Option<String>,
    /// Optional bearer token attached as `Authorization: Bearer <token>`
    /// on every outbound call to `person-service`. Read from
    /// `PERSON_SERVICE_TOKEN`. Ignored when
    /// `person_service_url` is `None`.
    pub person_service_token: Option<String>,
    /// Base URL of the upstream `worker-service`. Same semantics
    /// as `person_service_url`. Read from `WORKER_SERVICE_URL`.
    pub worker_service_url: Option<String>,
    /// Optional bearer token attached to every outbound call to
    /// `worker-service`. Read from `WORKER_SERVICE_TOKEN`.
    pub worker_service_token: Option<String>,
    /// reqwest timeout (seconds) applied to every outbound call to
    /// either upstream service. Default `10`. Read from
    /// `UPSTREAM_TIMEOUT_SECS`.
    pub upstream_timeout_secs: u64,
}

/// What `{:?}` shows of a secret: whether it is set, never its value (NFR-14).
fn secret(v: &Option<String>) -> &'static str {
    if v.is_some() { "<redacted>" } else { "<unset>" }
}

/// A URL with its password and query string taken out, where a credential may sit (NFR-14).
pub fn redact_url(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or("");
    let cut = if base.len() < url.len() {
        "?<redacted>"
    } else {
        ""
    };
    let Some((scheme, rest)) = base.split_once("://") else {
        return format!("{base}{cut}");
    };
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    let authority = match authority.rsplit_once('@') {
        Some((userinfo, host)) => {
            let user = userinfo.split(':').next().unwrap_or("");
            format!("{user}:<redacted>@{host}")
        }
        None => authority.to_string(),
    };
    let slash = if rest.contains('/') { "/" } else { "" };
    format!("{scheme}://{authority}{slash}{path}{cut}")
}

impl std::fmt::Debug for Config {
    /// Every setting but the secrets: the tokens and the webhook secret show only whether they are set, and URLs
    /// lose their password and query string (NFR-14). A `{:?}` of the config in a log line is then safe.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let url = |u: &Option<String>| u.as_deref().map(redact_url);
        f.debug_struct("Config")
            .field("database_url", &redact_url(&self.database_url))
            .field("server_host", &self.server_host)
            .field("server_port", &self.server_port)
            .field("rust_log", &self.rust_log)
            .field("otlp_endpoint", &url(&self.otlp_endpoint))
            .field("otel_service_name", &self.otel_service_name)
            .field("api_token", &secret(&self.api_token))
            .field("cors_origins", &self.cors_origins)
            .field("hl7v2_mllp_bind", &self.hl7v2_mllp_bind)
            .field("hl7v2_outbound_peer", &self.hl7v2_outbound_peer)
            .field("pas_outbox_max_retries", &self.pas_outbox_max_retries)
            .field("pas_sms_provider", &self.pas_sms_provider)
            .field("pas_rate_limit_rpm", &self.pas_rate_limit_rpm)
            .field(
                "lockout_client_address_after_count",
                &self.lockout_client_address_after_count,
            )
            .field("pas_webhook_url", &url(&self.pas_webhook_url))
            .field("pas_webhook_secret", &secret(&self.pas_webhook_secret))
            .field("pas_webhook_timeout_secs", &self.pas_webhook_timeout_secs)
            .field("person_service_url", &url(&self.person_service_url))
            .field("person_service_token", &secret(&self.person_service_token))
            .field("worker_service_url", &url(&self.worker_service_url))
            .field("worker_service_token", &secret(&self.worker_service_token))
            .field("upstream_timeout_secs", &self.upstream_timeout_secs)
            .finish()
    }
}

impl Config {
    /// Build a [`Config`] from process environment variables.
    ///
    /// `DATABASE_URL` is required; all other variables fall back to defaults.
    /// Returns [`Error::Config`] if `DATABASE_URL` is missing or unreadable.
    pub fn from_env() -> Result<Self> {
        env::validate()?;
        let database_url = env::secret("DATABASE_URL")?
            .ok_or_else(|| Error::config("DATABASE_URL is required"))?;
        let server_host = env::text("SERVER_HOST").unwrap_or_else(|| "0.0.0.0".to_string());
        let server_port = env::count::<u16>("SERVER_PORT")?;
        let rust_log = env::text("RUST_LOG").unwrap_or_else(|| "info".to_string());
        let otlp_endpoint = env::text("OTLP_ENDPOINT");
        let otel_service_name =
            env::text("OTEL_SERVICE_NAME").unwrap_or_else(|| "pas-axum".to_string());
        let api_token = env::secret("API_TOKEN")?;
        let cors_origins = env::text("CORS_ORIGINS")
            .map(|s| {
                s.split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect::<Vec<_>>()
            })
            // RCA-DECL-1: unset names no origin, and the server then allows any, with a warning (`cors_layer` in `main`).
            .unwrap_or(Vec::new());
        let hl7v2_mllp_bind = env::text("HL7V2_MLLP_BIND");
        let hl7v2_outbound_peer = env::text("HL7V2_OUTBOUND_PEER");
        let pas_outbox_max_retries = env::count::<u32>("PAS_OUTBOX_MAX_RETRIES")?;
        let pas_sms_provider = env::text("PAS_SMS_PROVIDER")
            .map(|s| s.trim().to_lowercase())
            .unwrap_or_else(|| "none".to_string());
        let pas_rate_limit_rpm = env::count::<u32>("PAS_RATE_LIMIT_RPM")?;
        let lockout_var =
            if env::text(LOCKOUT_VAR).is_none() && env::text(OLD_LOCKOUT_VAR).is_some() {
                OLD_LOCKOUT_VAR
            } else {
                LOCKOUT_VAR
            };
        let lockout_client_address_after_count = env::count::<u32>(lockout_var)?;
        let pas_webhook_url = env::text("PAS_WEBHOOK_URL");
        let pas_webhook_secret = env::secret("PAS_WEBHOOK_SECRET")?;
        let pas_webhook_timeout_secs = env::count::<u64>("PAS_WEBHOOK_TIMEOUT_SECS")?;
        let person_service_url = env::text("PERSON_SERVICE_URL");
        let person_service_token = env::secret("PERSON_SERVICE_TOKEN")?;
        let worker_service_url = env::text("WORKER_SERVICE_URL");
        let worker_service_token = env::secret("WORKER_SERVICE_TOKEN")?;
        let upstream_timeout_secs = env::count::<u64>("UPSTREAM_TIMEOUT_SECS")?;
        Ok(Self {
            database_url,
            server_host,
            server_port,
            rust_log,
            otlp_endpoint,
            otel_service_name,
            api_token,
            cors_origins,
            hl7v2_mllp_bind,
            hl7v2_outbound_peer,
            pas_outbox_max_retries,
            pas_sms_provider,
            pas_rate_limit_rpm,
            lockout_client_address_after_count,
            pas_webhook_url,
            pas_webhook_secret,
            pas_webhook_timeout_secs,
            person_service_url,
            person_service_token,
            worker_service_url,
            worker_service_token,
            upstream_timeout_secs,
        })
    }
}

/// Environment variables are process-global, and [`Config::from_env`] validates all of them: every test that
/// reads them that way, or sets one to a value that does not validate, holds this.
#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod tests {
    use super::*;

    /// Snapshot the env vars we touch so each test can restore the prior
    /// process state on the way out (so we don't pollute sibling tests).
    struct EnvGuard {
        keys: &'static [&'static str],
        saved: Vec<(&'static str, Option<String>)>,
    }

    impl EnvGuard {
        fn new(keys: &'static [&'static str]) -> Self {
            let saved = keys.iter().map(|k| (*k, std::env::var(k).ok())).collect();
            // Clear all of them to start from a known blank slate.
            for k in keys {
                // SAFETY: tests are serialized via TEST_ENV_LOCK.
                unsafe {
                    std::env::remove_var(k);
                }
            }
            Self { keys, saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in &self.saved {
                // SAFETY: tests are serialized via TEST_ENV_LOCK.
                unsafe {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
            for k in self.keys {
                // Best-effort scrub anything the test set that wasn't saved.
                if !self.saved.iter().any(|(sk, _)| sk == k) {
                    // SAFETY: tests are serialized via TEST_ENV_LOCK.
                    unsafe {
                        std::env::remove_var(k);
                    }
                }
            }
        }
    }

    const ENV_KEYS: &[&str] = &[
        "API_TOKEN",
        "PERSON_SERVICE_URL",
        "PERSON_SERVICE_TOKEN",
        "WORKER_SERVICE_TOKEN",
        "DATABASE_URL",
        "SERVER_HOST",
        "SERVER_PORT",
        "RUST_LOG",
        "OTLP_ENDPOINT",
        "OTEL_SERVICE_NAME",
        "PAS_SMS_PROVIDER",
        "PAS_RATE_LIMIT_RPM",
        "LOCKOUT_CLIENT_ADDRESS_AFTER_COUNT",
        "PAS_AUTH_LOCKOUT_FAILURES",
        "PAS_WEBHOOK_URL",
        "PAS_WEBHOOK_SECRET",
        "PAS_WEBHOOK_TIMEOUT_SECS",
    ];

    fn set(k: &str, v: &str) {
        // SAFETY: tests holding TEST_ENV_LOCK guarantee single-threaded access.
        unsafe { std::env::set_var(k, v) }
    }

    /// NFR-14: a `{:?}` of the configuration, as a log line might print it, holds no secret.
    #[test]
    fn debug_of_the_config_shows_no_secret() {
        let _lock = TEST_ENV_LOCK.blocking_lock();
        let _g = EnvGuard::new(ENV_KEYS);
        let needle = "NEEDLE7391secret";
        set(
            "DATABASE_URL",
            &format!("postgres://pas:{needle}@db.internal:5432/pas?sslpassword={needle}"),
        );
        set("API_TOKEN", needle);
        set(
            "PAS_WEBHOOK_URL",
            &format!("https://hooks.example/in?token={needle}"),
        );
        set("PAS_WEBHOOK_SECRET", needle);
        set(
            "PERSON_SERVICE_URL",
            &format!("https://svc:{needle}@person.internal/api"),
        );
        set("PERSON_SERVICE_TOKEN", needle);
        set("WORKER_SERVICE_TOKEN", needle);
        let cfg = Config::from_env().unwrap();
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("NEEDLE7391"), "{shown}");
        assert!(
            shown.contains("db.internal:5432/pas"),
            "the rest is still there: {shown}"
        );
        assert!(shown.contains("<redacted>"));
        assert!(format!("{cfg:#?}").contains("server_port"));
    }

    #[test]
    fn redact_url_keeps_where_and_drops_credentials() {
        assert_eq!(
            redact_url("postgres://u:p@h:5432/pas"),
            "postgres://u:<redacted>@h:5432/pas"
        );
        assert_eq!(
            redact_url("https://h/path?token=x#frag"),
            "https://h/path?<redacted>"
        );
        assert_eq!(redact_url("https://h"), "https://h");
        assert_eq!(redact_url("not a url"), "not a url");
        assert_eq!(
            redact_url("redis://:pw@cache:6379"),
            "redis://:<redacted>@cache:6379"
        );
    }

    #[test]
    fn test_from_env_requires_database_url() {
        let _lock = TEST_ENV_LOCK.blocking_lock();
        let _g = EnvGuard::new(ENV_KEYS);
        let err = Config::from_env().expect_err("missing DATABASE_URL should error");
        match err {
            Error::Config(msg) => assert!(msg.contains("DATABASE_URL"), "msg: {msg}"),
            other => panic!("expected Error::Config, got {other:?}"),
        }
    }

    #[test]
    fn test_from_env_populates_all_fields() {
        let _lock = TEST_ENV_LOCK.blocking_lock();
        let _g = EnvGuard::new(ENV_KEYS);

        set("DATABASE_URL", "postgres://u:p@h:5432/pas");
        set("SERVER_HOST", "127.0.0.1");
        set("SERVER_PORT", "9090");
        set("RUST_LOG", "debug");
        set("OTLP_ENDPOINT", "http://otlp:4317");
        set("OTEL_SERVICE_NAME", "pas-axum-staging");

        let cfg = Config::from_env().expect("all vars set");
        assert_eq!(cfg.database_url, "postgres://u:p@h:5432/pas");
        assert_eq!(cfg.server_host, "127.0.0.1");
        assert_eq!(cfg.server_port, 9090);
        assert_eq!(cfg.rust_log, "debug");
        assert_eq!(cfg.otlp_endpoint.as_deref(), Some("http://otlp:4317"));
        assert_eq!(cfg.otel_service_name, "pas-axum-staging");
    }

    #[test]
    fn test_from_env_uses_defaults() {
        let _lock = TEST_ENV_LOCK.blocking_lock();
        let _g = EnvGuard::new(ENV_KEYS);

        set("DATABASE_URL", "postgres://u:p@h:5432/pas");

        let cfg = Config::from_env().expect("DATABASE_URL is enough");
        assert_eq!(cfg.database_url, "postgres://u:p@h:5432/pas");
        assert_eq!(cfg.server_host, "0.0.0.0");
        assert_eq!(cfg.server_port, 8080);
        assert_eq!(cfg.rust_log, "info");
        assert!(cfg.otlp_endpoint.is_none());
        // Service name has a default — it's always populated.
        assert_eq!(cfg.otel_service_name, "pas-axum");
        // SMS provider defaults to "none".
        assert_eq!(cfg.pas_sms_provider, "none");
        // Rate-limit defaults: 600 rpm, 60 burst.
        assert_eq!(cfg.pas_rate_limit_rpm, 600);
        assert_eq!(cfg.lockout_client_address_after_count, 0);
        // Webhook publisher disabled by default.
        assert!(cfg.pas_webhook_url.is_none());
        assert!(cfg.pas_webhook_secret.is_none());
        assert_eq!(cfg.pas_webhook_timeout_secs, 10);
    }

    #[test]
    fn test_from_env_parses_webhook_overrides() {
        let _lock = TEST_ENV_LOCK.blocking_lock();
        let _g = EnvGuard::new(ENV_KEYS);

        set("DATABASE_URL", "postgres://u:p@h:5432/pas");
        set("PAS_WEBHOOK_URL", "https://hooks.example.com/pas");
        set("PAS_WEBHOOK_SECRET", "supersecret");
        set("PAS_WEBHOOK_TIMEOUT_SECS", "30");

        let cfg = Config::from_env().expect("env parses");
        assert_eq!(
            cfg.pas_webhook_url.as_deref(),
            Some("https://hooks.example.com/pas")
        );
        assert_eq!(cfg.pas_webhook_secret.as_deref(), Some("supersecret"));
        assert_eq!(cfg.pas_webhook_timeout_secs, 30);
    }

    #[test]
    fn test_from_env_parses_rate_limit_overrides() {
        let _lock = TEST_ENV_LOCK.blocking_lock();
        let _g = EnvGuard::new(ENV_KEYS);

        set("DATABASE_URL", "postgres://u:p@h:5432/pas");
        set("PAS_RATE_LIMIT_RPM", "120");
        set("LOCKOUT_CLIENT_ADDRESS_AFTER_COUNT", "5");

        let cfg = Config::from_env().expect("env parses");
        assert_eq!(cfg.pas_rate_limit_rpm, 120);
        assert_eq!(cfg.lockout_client_address_after_count, 5);
    }

    /// A deployment that set the lockout under its old name keeps it, and the new name wins when both are set.
    #[test]
    fn test_from_env_reads_the_old_lockout_name_only_without_the_new() {
        let _lock = TEST_ENV_LOCK.blocking_lock();
        let _g = EnvGuard::new(ENV_KEYS);

        set("DATABASE_URL", "postgres://u:p@h:5432/pas");
        set("PAS_AUTH_LOCKOUT_FAILURES", "7");
        let cfg = Config::from_env().expect("env parses");
        assert_eq!(cfg.lockout_client_address_after_count, 7);

        set("LOCKOUT_CLIENT_ADDRESS_AFTER_COUNT", "3");
        let cfg = Config::from_env().expect("env parses");
        assert_eq!(cfg.lockout_client_address_after_count, 3);

        set("LOCKOUT_CLIENT_ADDRESS_AFTER_COUNT", "0");
        let cfg = Config::from_env().expect("env parses");
        assert_eq!(
            cfg.lockout_client_address_after_count, 0,
            "the new name set to 0 turns the lockout off, whatever the old one says"
        );
    }

    #[test]
    fn test_from_env_normalizes_sms_provider_value() {
        let _lock = TEST_ENV_LOCK.blocking_lock();
        let _g = EnvGuard::new(ENV_KEYS);

        set("DATABASE_URL", "postgres://u:p@h:5432/pas");
        // Uppercase + extra whitespace must normalize cleanly.
        set("PAS_SMS_PROVIDER", "  LOG  ");

        let cfg = Config::from_env().expect("env parses");
        assert_eq!(cfg.pas_sms_provider, "log");
    }

    #[test]
    fn test_from_env_refuses_an_unparseable_port() {
        let _lock = TEST_ENV_LOCK.blocking_lock();
        let _g = EnvGuard::new(ENV_KEYS);

        set("DATABASE_URL", "postgres://u:p@h:5432/pas");
        set("SERVER_PORT", "not-a-number");

        // QUAL-6: a bad number stops start-up and names the variable; it is no longer replaced by the default.
        match Config::from_env().expect_err("a bad port is refused") {
            Error::Config(msg) => assert!(msg.contains("SERVER_PORT"), "msg: {msg}"),
            other => panic!("expected Error::Config, got {other:?}"),
        }
    }
}
