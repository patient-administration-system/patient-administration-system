//! Error types for the Patient Administration System

use thiserror::Error;

/// Result type alias for PAS operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Error types for the Patient Administration System.
#[derive(Error, Debug)]
pub enum Error {
    #[error("Database error: {0}")]
    Database(#[from] sqlx::Error),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Validation error: {0}")]
    Validation(String),

    /// The request is well formed but cannot be met as asked, such as a page limit or cursor that is not
    /// valid. Maps to 422 with `code` `unprocessable_entity`, as axa answers it.
    #[error("{0}")]
    Unprocessable(String),

    #[error("Invalid state transition: {0}")]
    InvalidStateTransition(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    /// An `If-Match` precondition no longer holds: someone else changed the record (OFH-1).
    #[error("Precondition failed: {0}")]
    PreconditionFailed(String),

    /// The caller must say which version of the record it read (`If-Match`) and did not. Maps to 428 (OFH-1).
    #[error("Precondition required: {0}")]
    PreconditionRequired(String),

    /// The caller may not do this: a consent it needs is not there (DTAC-7). Maps to 403.
    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("Search error: {0}")]
    Search(String),

    #[error("Streaming error: {0}")]
    Streaming(String),

    /// A receiver refused an event in a way a retry cannot change (a 400 or a 422; an HL7 `AR`). The outbox
    /// dead-letters it at once (NFR-32).
    #[error("Delivery rejected: {0}")]
    DeliveryRejected(String),

    /// A receiver could not take an event now (a 503, a 429, a timeout; an HL7 `AE`), and said when to try
    /// again if it did (`Retry-After`). The outbox tries again after a backoff (NFR-32).
    #[error("Delivery deferred: {message}")]
    DeliveryDeferred {
        message: String,
        retry_after_secs: Option<u64>,
    },

    #[error("FHIR error: {0}")]
    Fhir(String),

    #[error("Render error: {0}")]
    Render(String),

    #[error("Configuration error: {0}")]
    Config(String),

    /// An upstream service (`person-service` / `worker-service`) was
    /// unreachable, returned a non-translatable non-2xx, or otherwise failed
    /// in a way the PAS cannot recover from per-request. Maps to
    /// `503 + UPSTREAM_UNAVAILABLE`. Translatable 4xx envelopes from upstream
    /// are surfaced as the matching variant (`NotFound`, `Validation`,
    /// `Conflict`) instead — see `src/upstream/`.
    #[error("Upstream service error: {0}")]
    Upstream(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

/// A business rule's refusal (the domain crate) becomes the server variant of the same name, so the HTTP
/// status it maps to is the one it had before the split.
impl From<patient_administration_system_domain::Error> for Error {
    fn from(e: patient_administration_system_domain::Error) -> Self {
        use patient_administration_system_domain::Error as D;
        match e {
            D::NotFound(m) => Error::NotFound(m),
            D::Validation(m) => Error::Validation(m),
            D::Unprocessable(m) => Error::Unprocessable(m),
            D::InvalidStateTransition(m) => Error::InvalidStateTransition(m),
            D::Conflict(m) => Error::Conflict(m),
            D::Config(m) => Error::Config(m),
        }
    }
}

impl Error {
    /// Build a `Forbidden` error.
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Error::Forbidden(msg.into())
    }

    /// Build a `NotFound` error.
    pub fn not_found(msg: impl Into<String>) -> Self {
        Error::NotFound(msg.into())
    }

    /// Build a `Validation` error.
    pub fn validation(msg: impl Into<String>) -> Self {
        Error::Validation(msg.into())
    }

    /// Build an `InvalidStateTransition` error.
    pub fn invalid_transition(msg: impl Into<String>) -> Self {
        Error::InvalidStateTransition(msg.into())
    }

    /// Build a `Conflict` error.
    pub fn conflict(msg: impl Into<String>) -> Self {
        Error::Conflict(msg.into())
    }

    /// Build an `Internal` error.
    pub fn internal(msg: impl Into<String>) -> Self {
        Error::Internal(msg.into())
    }

    /// Build a `Config` error.
    pub fn config(msg: impl Into<String>) -> Self {
        Error::Config(msg.into())
    }

    /// Build a `Render` error.
    pub fn render(msg: impl Into<String>) -> Self {
        Error::Render(msg.into())
    }

    /// Build a `PreconditionFailed` error (412): the caller's `If-Match` version is no longer the stored one,
    /// so the write was refused and nothing changed. See [`crate::api::rest::concurrency`].
    pub fn precondition_failed(msg: impl Into<String>) -> Self {
        Error::PreconditionFailed(msg.into())
    }

    /// Build a `PreconditionRequired` error (428): the route needs an `If-Match` version and the request sent
    /// none. See [`crate::api::rest::concurrency::require_if_match`].
    pub fn precondition_required(msg: impl Into<String>) -> Self {
        Error::PreconditionRequired(msg.into())
    }

    /// Build an `Upstream` error.
    pub fn upstream(msg: impl Into<String>) -> Self {
        Error::Upstream(msg.into())
    }

    /// The text that may leave the process in an API or HL7 reply.
    ///
    /// Errors whose text is written for the caller (not found, validation,
    /// conflict, forbidden, FHIR, state transition) pass through. The rest
    /// carry text from libraries and other services (SQL, constraint and
    /// table names, URLs): those are logged in full with a short reference
    /// and the caller gets generic text and the reference.
    pub fn client_message(&self) -> String {
        let what = match self {
            Error::NotFound(_)
            | Error::Validation(_)
            | Error::Unprocessable(_)
            | Error::InvalidStateTransition(_)
            | Error::Conflict(_)
            | Error::PreconditionFailed(_)
            | Error::PreconditionRequired(_)
            | Error::Forbidden(_)
            | Error::Fhir(_) => return self.to_string(),
            Error::Database(_) => "Database error",
            Error::Search(_) => "Search error",
            Error::Streaming(_) | Error::DeliveryRejected(_) | Error::DeliveryDeferred { .. } => {
                "Streaming error"
            }
            Error::Render(_) => "Render error",
            Error::Config(_) => "Configuration error",
            Error::Upstream(_) => "Upstream service error",
            Error::Internal(_) => "Internal error",
        };
        let reference: String = uuid::Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(8)
            .collect();
        tracing::error!(%reference, error = %self, "error text withheld from the caller");
        format!("{what} (reference {reference})")
    }
}

/// Say so when a step whose failure must not pass unseen fails, in places where the caller cannot do
/// anything about it (QUAL-8). `let _ = step.await;` hid these.
pub trait LogErr {
    /// A step that should not be lost (an audit row, an outbox event): logged at `error`.
    fn log_error(self, what: &str);
    /// A best-effort step (an in-process event after the commit): logged at `warn`.
    fn log_warn(self, what: &str);
}

impl<T, E: std::fmt::Display> LogErr for std::result::Result<T, E> {
    fn log_error(self, what: &str) {
        if let Err(e) = self {
            tracing::error!(what, error = %e, "a step that should not be lost failed and was not retried");
        }
    }

    fn log_warn(self, what: &str) {
        if let Err(e) = self {
            tracing::warn!(what, error = %e, "a best-effort step failed");
        }
    }
}

/// [`Error::client_message`] for any error a handler might hold: a
/// `crate::Error` is sanitised, any other error (such as an HL7 parse
/// error, which only describes the caller's own message) is shown as is.
pub fn client_text<E: std::fmt::Display + 'static>(e: &E) -> String {
    #[expect(
        clippy::as_conversions,
        reason = "not a numeric conversion: the coercion of `e` to `&dyn Any` for the downcast"
    )]
    let any = e as &dyn std::any::Any;
    match any.downcast_ref::<Error>() {
        Some(err) => err.client_message(),
        None => e.to_string(),
    }
}

#[cfg(test)]
mod log_err_tests {
    use super::LogErr;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if let Ok(mut v) = self.0.lock() {
                v.extend_from_slice(buf);
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
        type Writer = Capture;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    fn logged(f: impl FnOnce()) -> String {
        let cap = Capture::default();
        let sub = tracing_subscriber::fmt()
            .with_writer(cap.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(sub, f);
        // RCA-DECL-1: test-only log capture; a poisoned buffer is captured as no text.
        let bytes = cap
            .0
            .lock()
            .map(|v| v.clone())
            .unwrap_or_else(|_| Vec::new());
        String::from_utf8_lossy(&bytes).to_string()
    }

    #[test]
    fn a_failed_step_is_logged_with_what_it_was_and_why() {
        let text = logged(|| {
            Err::<(), _>("connection reset").log_error("audit log write");
            Err::<(), _>("channel closed").log_warn("in-process event");
        });
        assert!(
            text.contains("ERROR") && text.contains("audit log write"),
            "{text}"
        );
        assert!(text.contains("connection reset"), "{text}");
        assert!(
            text.contains("WARN") && text.contains("in-process event"),
            "{text}"
        );
    }

    #[test]
    fn a_step_that_worked_logs_nothing() {
        let text = logged(|| {
            Ok::<(), &str>(()).log_error("audit log write");
            Ok::<(), &str>(()).log_warn("in-process event");
        });
        assert!(text.is_empty(), "{text}");
    }
}

#[cfg(test)]
mod client_message_tests {
    use super::*;

    #[test]
    fn database_text_never_reaches_the_caller() {
        let e = Error::Database(sqlx::Error::Protocol(
            "relation \"patients\" does not exist; constraint uq_x".into(),
        ));
        let text = e.client_message();
        assert!(!text.contains("relation") && !text.contains("patients") && !text.contains("uq_x"));
        assert!(text.starts_with("Database error (reference "), "{text}");
    }

    #[test]
    fn internal_config_and_upstream_text_is_withheld() {
        for e in [
            Error::internal("secret path /srv/x"),
            Error::config("PAS_SECRET missing"),
            Error::upstream("http://person-service:5180/api/persons failed"),
        ] {
            let text = e.client_message();
            assert!(
                !text.contains("/srv") && !text.contains("PAS_SECRET") && !text.contains("5180"),
                "{text}"
            );
        }
    }

    #[test]
    fn messages_written_for_the_caller_pass_through() {
        assert_eq!(
            Error::validation("name is required").client_message(),
            "Validation error: name is required"
        );
        assert_eq!(
            Error::not_found("appointment").client_message(),
            "Not found: appointment"
        );
    }

    #[test]
    fn client_text_sanitises_a_crate_error_and_shows_other_errors() {
        let e = Error::Database(sqlx::Error::Protocol("relation \"x\"".into()));
        assert!(!client_text(&e).contains("relation"));
        assert_eq!(client_text(&"bad segment"), "bad segment".to_string());
    }

    #[test]
    fn search_streaming_and_render_text_is_withheld() {
        for e in [
            Error::Search("index /var/pas/tantivy is locked".into()),
            Error::Streaming("broker 10.0.0.1 refused".into()),
            Error::DeliveryRejected("broker 10.0.0.1 refused".into()),
            Error::Render("template /srv/x.tera".into()),
        ] {
            let text = e.client_message();
            assert!(
                !text.contains("/var") && !text.contains("10.0.0.1") && !text.contains("/srv"),
                "{text}"
            );
        }
    }

    #[test]
    fn domain_error_conversion_and_render_helper_preserve_kind() {
        use patient_administration_system_domain::Error as D;
        assert!(matches!(Error::from(D::not_found("x")), Error::NotFound(_)));
        assert!(matches!(
            Error::from(D::validation("x")),
            Error::Validation(_)
        ));
        assert!(matches!(
            Error::from(D::Unprocessable("x".into())),
            Error::Unprocessable(_)
        ));
        assert!(matches!(
            Error::from(D::invalid_transition("x")),
            Error::InvalidStateTransition(_)
        ));
        assert!(matches!(Error::from(D::conflict("x")), Error::Conflict(_)));
        assert!(matches!(Error::from(D::config("x")), Error::Config(_)));
        assert!(matches!(Error::render("bad template"), Error::Render(_)));
    }
}
