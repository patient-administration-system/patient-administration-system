//! HTTP webhook outbound publisher (v0.14).
//!
//! Implements [`EventPublisher`] by POSTing each outbox [`DomainEvent`] as
//! JSON to a configured URL. Pairs cleanly with the existing dispatcher /
//! dead-letter machinery from v0.5: a non-2xx response (or a transport
//! failure) returns `Error::Streaming`, which leaves the outbox row
//! unpublished so the next dispatcher tick will retry it; once the retry
//! budget (`PAS_OUTBOX_MAX_RETRIES`) is exhausted the row moves to
//! `outbox_dead_letters` like any other publish failure.
//!
//! ## Wire format
//!
//! `POST <url>` with `Content-Type: application/json`. The body is the
//! serialised `DomainEvent`:
//!
//! ```json
//! {
//!   "id":         "9e7e…",
//!   "event_type": "EncounterAdmitted",
//!   "payload":    { ... },
//!   "at":         "2026-05-25T12:00:00Z"
//! }
//! ```
//!
//! Headers:
//!
//! | Header               | Always sent? | Notes                                       |
//! |----------------------|--------------|---------------------------------------------|
//! | `Content-Type`       | yes          | `application/json`                          |
//! | `X-PAS-Event-Id`     | yes          | UUID of the event                           |
//! | `X-PAS-Event-Type`   | yes          | e.g. `EncounterAdmitted`                    |
//! | `X-PAS-Signature-V1` | when secret set | `t=<unix seconds>,v1=<lowercase hex>`: HMAC-SHA256, keyed by the secret, over the timestamp, a dot and the raw body (TSC-13). Receivers MUST verify it in constant time, refuse a timestamp more than five minutes from their clock, and drop an `X-PAS-Event-Id` already seen. [`WebhookEventPublisher::verify_timed`] does the first two. |
//! | `X-PAS-Signature`    | when secret set | `sha256=<lowercase hex>` of HMAC-SHA256 over the raw body only. Deprecated: it does not cover the time, so a captured delivery can be replayed. Sent beside the V1 header for one release, then removed. |
//!
//! No bearer / static auth header is sent; HMAC is the only auth mode in
//! v0.14. Use `PAS_WEBHOOK_SECRET` to enable it.
//!
//! ## Failure semantics
//!
//! - 2xx response (any) → `Ok(())`; outbox row marked published.
//! - 4xx / 5xx → `Err(Error::Streaming(...))`; outbox row stays in the
//!   pending state and the dispatcher will retry on its next tick.
//! - Transport failure (DNS, TLS, connect, read, timeout) → same as above.
//! - Receivers should be idempotent on `X-PAS-Event-Id` — the dispatcher
//!   will retry on any non-2xx, including post-200 network failures the
//!   server already committed locally.

use std::time::Duration;

use async_trait::async_trait;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::streaming::{DomainEvent, EventPublisher};
use crate::{Error, Result};

type HmacSha256 = Hmac<Sha256>;

/// Default request timeout when `PAS_WEBHOOK_TIMEOUT_SECS` is unset.
pub const DEFAULT_TIMEOUT_SECS: u64 = 10;

/// HTTP webhook publisher. Built once at startup; cheap to clone via
/// `Arc`.
pub struct WebhookEventPublisher {
    url: String,
    secret: Option<Vec<u8>>,
    client: reqwest::Client,
}

impl WebhookEventPublisher {
    /// Build a new webhook publisher.
    ///
    /// * `url` — full URL the publisher will POST to. Empty string is
    ///   rejected (callers should branch on this in `main.rs`).
    /// * `secret` — optional HMAC-SHA256 secret. When `Some`, every
    ///   request carries an `X-PAS-Signature: sha256=<hex>` header.
    /// * `timeout` — request timeout. The dispatcher polls every 2 s so
    ///   we want this strictly shorter than the poll interval to keep
    ///   the loop responsive.
    pub fn new(url: impl Into<String>, secret: Option<Vec<u8>>, timeout: Duration) -> Result<Self> {
        let url = url.into();
        if url.is_empty() {
            return Err(Error::Streaming("webhook URL must be non-empty".into()));
        }
        crate::tls::ensure_provider();
        let client = reqwest::Client::builder()
            .timeout(timeout)
            // An answer that sends the event elsewhere is not followed: a receiver must not choose who gets it.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| Error::Streaming(format!("build reqwest client: {e}")))?;
        Ok(Self {
            url,
            secret,
            client,
        })
    }

    /// Compute `sha256=<lowercase hex>` HMAC of `body` under `secret`.
    /// Public for unit-testing receivers in-tree.
    pub fn sign(secret: &[u8], body: &[u8]) -> String {
        // Hmac::new_from_slice never panics for any key length; we accept
        // any non-empty secret. (Constant-time verification on the receive
        // side is the receiver's responsibility.)
        let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
            // Not reachable (HMAC-SHA256 takes a key of any length). An empty signature fails every receiver's
            // check, which is the safe way to be wrong.
            return String::new();
        };
        mac.update(body);
        let result = mac.finalize().into_bytes();
        let mut out = String::new();
        out.push_str("sha256=");
        for byte in result {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }

    /// `t=<unix seconds>,v1=<lowercase hex>`: HMAC-SHA256 under `secret` of the timestamp, a dot and the body
    /// (TSC-13), sent as `X-PAS-Signature-V1`. Signing the time with the body lets a receiver refuse a captured
    /// delivery that is replayed later, which the body-only `X-PAS-Signature` cannot.
    pub fn sign_timed(secret: &[u8], unix_seconds: i64, body: &[u8]) -> String {
        let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
            // Not reachable (HMAC-SHA256 takes a key of any length); an empty value fails every check.
            return String::new();
        };
        mac.update(unix_seconds.to_string().as_bytes());
        mac.update(b".");
        mac.update(body);
        let mut out = format!("t={unix_seconds},v1=");
        for byte in mac.finalize().into_bytes() {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }

    /// What a receiver does with `X-PAS-Signature-V1`: true only when `header` is `t=...,v1=...`, its timestamp is
    /// within `tolerance_secs` of `now_unix` (either side), and its HMAC over the timestamp, a dot and `body`
    /// matches, compared in constant time. Receivers should also drop an `X-PAS-Event-Id` they have already seen.
    pub fn verify_timed(
        secret: &[u8],
        header: &str,
        body: &[u8],
        now_unix: i64,
        tolerance_secs: i64,
    ) -> bool {
        let mut t = None;
        let mut v1 = None;
        for part in header.split(',') {
            match part.trim().split_once('=') {
                Some(("t", value)) => t = value.parse::<i64>().ok(),
                Some(("v1", value)) => v1 = Some(value),
                _ => {}
            }
        }
        let (Some(t), Some(v1)) = (t, v1) else {
            return false;
        };
        if now_unix
            .checked_sub(t)
            .is_none_or(|age| age.checked_abs().is_none_or(|a| a > tolerance_secs))
        {
            return false;
        }
        let Some(expected) = decode_hex(v1) else {
            return false;
        };
        let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
            return false;
        };
        mac.update(t.to_string().as_bytes());
        mac.update(b".");
        mac.update(body);
        mac.verify_slice(&expected).is_ok()
    }

    /// The configured destination URL (for logs and tests).
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// Lowercase or uppercase hex to bytes; `None` for anything else.
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| {
            text.get(i..i.checked_add(2)?)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect()
}

#[async_trait]
impl EventPublisher for WebhookEventPublisher {
    async fn publish(&self, event: DomainEvent) -> Result<()> {
        let body = serde_json::to_vec(&event)
            .map_err(|e| Error::Streaming(format!("serialise event: {e}")))?;
        let mut req = self
            .client
            .post(&self.url)
            .header("content-type", "application/json")
            .header("x-pas-event-id", event.id.to_string())
            .header("x-pas-event-type", &event.event_type);
        if let Some(secret) = &self.secret {
            // Both forms for one release, so a receiver can move to the timed one before the other goes (TSC-13).
            req = req
                .header("x-pas-signature", Self::sign(secret, &body))
                .header(
                    "x-pas-signature-v1",
                    Self::sign_timed(secret, jiff::Timestamp::now().as_second(), &body),
                );
        }
        let resp = req
            .body(body)
            .send()
            .await
            .map_err(|e| Error::DeliveryDeferred {
                message: format!(
                    "webhook POST to {}: {}",
                    crate::disclosures::origin(&self.url),
                    e.without_url()
                ),
                retry_after_secs: None,
            })?;
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        classify(
            &crate::disclosures::origin(&self.url),
            resp.status().as_u16(),
            retry_after.as_deref(),
        )
    }

    /// Every event goes to the one URL; only its origin is named.
    fn recipients(&self, _event_type: &str) -> Vec<String> {
        vec![format!("webhook {}", crate::disclosures::origin(&self.url))]
    }
}

/// What a webhook's answer means for the outbox (NFR-32). A 2xx is delivered. A status a retry cannot change
/// (400, 404, 409, 410, 413, 415, 422) is rejected and dead-lettered at once. Anything else (408, 429, 5xx, a
/// 401 or 403 while credentials are fixed, an odd status) is deferred, with `Retry-After` in seconds when the
/// receiver gave one. The receiver's body is not kept: it may echo the event (NFR-33). `origin` is the address without its
/// path and query, which can hold a token (NFR-14): the message is stored, logged and shown.
pub fn classify(origin: &str, status: u16, retry_after: Option<&str>) -> Result<()> {
    match status {
        200..=299 => Ok(()),
        400 | 404 | 409 | 410 | 413 | 415 | 422 => Err(Error::DeliveryRejected(format!(
            "webhook POST to {origin} returned {status}"
        ))),
        _ => Err(Error::DeliveryDeferred {
            message: format!("webhook POST to {origin} returned {status}"),
            retry_after_secs: retry_after.and_then(|v| v.trim().parse::<u64>().ok()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Recorder for what the one-shot HTTP server received.
    type Recorder = std::sync::Arc<
        tokio::sync::Mutex<Option<(Vec<u8>, std::collections::HashMap<String, String>)>>,
    >;

    /// Tiny ad-hoc HTTP/1.1 server that accepts one request, returns a
    /// configurable status, and shuts down. Avoids pulling in a mock-server
    /// dep — we only need a single connection per test.
    async fn start_oneshot_server(status_line: &'static str, recorder: Recorder) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::with_capacity(4096);
            let mut tmp = [0u8; 1024];
            loop {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(header_end) = find_double_crlf(&buf) {
                    // Parse the Content-Length to know how many more body bytes to read.
                    let headers_str = std::str::from_utf8(&buf[..header_end]).unwrap();
                    let mut headers: std::collections::HashMap<String, String> =
                        std::collections::HashMap::new();
                    for line in headers_str.split("\r\n").skip(1) {
                        if let Some((k, v)) = line.split_once(": ") {
                            headers.insert(k.to_ascii_lowercase(), v.to_string());
                        }
                    }
                    let content_length: usize = headers
                        .get("content-length")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let body_so_far = buf.len() - (header_end + 4);
                    if body_so_far >= content_length {
                        let body =
                            buf[(header_end + 4)..(header_end + 4 + content_length)].to_vec();
                        *recorder.lock().await = Some((body, headers));
                        let response = format!("{status_line}\r\nContent-Length: 0\r\n\r\n");
                        sock.write_all(response.as_bytes()).await.unwrap();
                        sock.shutdown().await.ok();
                        break;
                    }
                }
            }
        });
        addr
    }

    fn find_double_crlf(buf: &[u8]) -> Option<usize> {
        buf.windows(4).position(|w| w == b"\r\n\r\n")
    }

    #[test]
    fn test_sign_produces_expected_hmac_sha256_hex() {
        // Reference vector: empty body, key "key" — HMAC-SHA256("key", "") =
        // 5d5d139563c95b5967b9bd9a8c9b233a9dedb45072794cd232dc1b74832607d0
        let sig = WebhookEventPublisher::sign(b"key", b"");
        assert_eq!(
            sig,
            "sha256=5d5d139563c95b5967b9bd9a8c9b233a9dedb45072794cd232dc1b74832607d0"
        );
    }

    #[test]
    fn test_sign_changes_with_body() {
        let a = WebhookEventPublisher::sign(b"secret", b"{}");
        let b = WebhookEventPublisher::sign(b"secret", b"{\"x\":1}");
        assert_ne!(a, b);
        assert!(a.starts_with("sha256="));
        assert_eq!(a.len(), 7 + 64);
    }

    /// TSC-13: the timed signature verifies, and a changed timestamp, body or secret, a stale time, or a
    /// malformed header does not.
    #[test]
    fn a_timed_signature_verifies_and_any_change_or_a_stale_time_fails() {
        let (secret, t, body) = (
            b"secret".as_slice(),
            1_800_000_000_i64,
            br#"{"id":1}"#.as_slice(),
        );
        let header = WebhookEventPublisher::sign_timed(secret, t, body);
        assert!(header.starts_with(&format!("t={t},v1=")), "{header}");
        assert!(WebhookEventPublisher::verify_timed(
            secret,
            &header,
            body,
            t + 60,
            300
        ));
        assert!(
            WebhookEventPublisher::verify_timed(secret, &header, body, t - 60, 300),
            "a receiver clock behind"
        );
        // Another time with the same MAC: the time is signed.
        let moved = header.replacen(&format!("t={t}"), &format!("t={}", t + 1), 1);
        assert!(!WebhookEventPublisher::verify_timed(
            secret, &moved, body, t, 300
        ));
        assert!(!WebhookEventPublisher::verify_timed(
            secret,
            &header,
            br#"{"id":2}"#,
            t,
            300
        ));
        assert!(!WebhookEventPublisher::verify_timed(
            b"other", &header, body, t, 300
        ));
        // Replayed after the tolerance.
        assert!(!WebhookEventPublisher::verify_timed(
            secret,
            &header,
            body,
            t + 301,
            300
        ));
        for bad in [
            "",
            "t=1",
            "v1=00",
            "t=x,v1=00",
            "t=1800000000,v1=zz",
            "t=1800000000,v1=abc",
        ] {
            assert!(
                !WebhookEventPublisher::verify_timed(secret, bad, body, t, 300),
                "{bad}"
            );
        }
        // The body-only form differs, so a receiver cannot mistake one for the other.
        assert_ne!(header, WebhookEventPublisher::sign(secret, body));
    }

    #[test]
    fn test_sign_changes_with_secret() {
        let a = WebhookEventPublisher::sign(b"secret-A", b"body");
        let b = WebhookEventPublisher::sign(b"secret-B", b"body");
        assert_ne!(a, b);
    }

    #[test]
    fn test_new_rejects_empty_url() {
        let ok =
            WebhookEventPublisher::new("https://hook.example/pas", None, Duration::from_secs(1))
                .expect("valid URL");
        assert_eq!(ok.url(), "https://hook.example/pas");
        let err = match WebhookEventPublisher::new("", None, Duration::from_secs(1)) {
            Ok(_) => panic!("empty URL must be rejected"),
            Err(e) => e,
        };
        assert!(matches!(err, Error::Streaming(_)));
    }

    #[tokio::test]
    async fn test_publish_posts_body_and_headers() {
        let recorder = std::sync::Arc::new(tokio::sync::Mutex::new(None));
        let addr = start_oneshot_server("HTTP/1.1 200 OK", recorder.clone()).await;
        let pub_ = WebhookEventPublisher::new(
            format!("http://{addr}/hook"),
            Some(b"shared-secret".to_vec()),
            Duration::from_secs(5),
        )
        .unwrap();
        let event = DomainEvent::new("EncounterAdmitted", json!({ "person_id": "abc" }));
        let event_id = event.id;
        pub_.publish(event).await.expect("2xx must be Ok");

        let (body, headers) = recorder
            .lock()
            .await
            .clone()
            .expect("server recorded request");
        // Body is the serialised DomainEvent.
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["event_type"], "EncounterAdmitted");
        assert_eq!(parsed["payload"]["person_id"], "abc");
        assert_eq!(parsed["id"], event_id.to_string());
        // Required headers are present.
        assert_eq!(
            headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            headers.get("x-pas-event-id").map(String::as_str),
            Some(event_id.to_string().as_str())
        );
        assert_eq!(
            headers.get("x-pas-event-type").map(String::as_str),
            Some("EncounterAdmitted")
        );
        // Signature header is present and matches the body.
        let expected_sig = WebhookEventPublisher::sign(b"shared-secret", &body);
        assert_eq!(
            headers.get("x-pas-signature").map(String::as_str),
            Some(expected_sig.as_str())
        );
    }

    #[tokio::test]
    async fn test_publish_omits_signature_header_when_no_secret() {
        let recorder = std::sync::Arc::new(tokio::sync::Mutex::new(None));
        let addr = start_oneshot_server("HTTP/1.1 200 OK", recorder.clone()).await;
        let pub_ =
            WebhookEventPublisher::new(format!("http://{addr}/hook"), None, Duration::from_secs(5))
                .unwrap();
        pub_.publish(DomainEvent::new("PatientCreated", json!({})))
            .await
            .expect("ok");
        let (_, headers) = recorder.lock().await.clone().unwrap();
        assert!(!headers.contains_key("x-pas-signature"));
        assert!(!headers.contains_key("x-pas-signature-v1"));
    }

    #[tokio::test]
    async fn test_publish_non_2xx_returns_streaming_err() {
        let recorder = std::sync::Arc::new(tokio::sync::Mutex::new(None));
        let addr = start_oneshot_server("HTTP/1.1 500 Internal Server Error", recorder).await;
        let pub_ =
            WebhookEventPublisher::new(format!("http://{addr}/hook"), None, Duration::from_secs(5))
                .unwrap();
        let err = pub_
            .publish(DomainEvent::new("PatientCreated", json!({})))
            .await
            .expect_err("500 must surface as Err");
        match err {
            Error::DeliveryDeferred { message, .. } => {
                assert!(message.contains("500"), "msg: {message}")
            }
            other => panic!("expected DeliveryDeferred, got {other:?}"),
        }
    }

    #[test]
    fn test_classify_by_status() {
        assert!(classify("u", 204, None).is_ok());
        for permanent in [400, 404, 409, 410, 413, 415, 422] {
            assert!(
                matches!(
                    classify("u", permanent, None),
                    Err(Error::DeliveryRejected(_))
                ),
                "{permanent}"
            );
        }
        for later in [408, 429, 500, 502, 503, 504, 401, 403, 302] {
            assert!(
                matches!(
                    classify("u", later, None),
                    Err(Error::DeliveryDeferred { .. })
                ),
                "{later}"
            );
        }
        match classify("u", 503, Some(" 120 ")) {
            Err(Error::DeliveryDeferred {
                retry_after_secs, ..
            }) => assert_eq!(retry_after_secs, Some(120)),
            other => panic!("{other:?}"),
        }
        // An HTTP-date Retry-After is not read; the outbox's own backoff applies.
        match classify("u", 429, Some("Wed, 21 Oct 2026 07:28:00 GMT")) {
            Err(Error::DeliveryDeferred {
                retry_after_secs, ..
            }) => assert_eq!(retry_after_secs, None),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn test_publish_transport_failure_returns_streaming_err() {
        // Port 1 is reserved (tcpmux); on macOS the connect fails immediately.
        let pub_ =
            WebhookEventPublisher::new("http://127.0.0.1:1/hook", None, Duration::from_millis(500))
                .unwrap();
        let err = pub_
            .publish(DomainEvent::new("PatientCreated", json!({})))
            .await
            .expect_err("transport failure must surface as Err");
        assert!(matches!(err, Error::DeliveryDeferred { .. }));
    }

    /// FND-34: the address was logged and stored whole, and many receivers put a token in it.
    #[tokio::test]
    async fn an_error_names_the_receiver_without_its_path_or_query() {
        let recorder = std::sync::Arc::new(tokio::sync::Mutex::new(None));
        let up = start_oneshot_server("HTTP/1.1 500 Internal Server Error", recorder).await;
        for host in [up.to_string(), "127.0.0.1:1".to_string()] {
            let url = format!("http://{host}/hook/PATH-TOKEN?key=QUERY-TOKEN");
            let err = WebhookEventPublisher::new(url, None, Duration::from_secs(5))
                .unwrap()
                .publish(DomainEvent::new("PatientCreated", json!({})))
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains(&format!("http://{host}")), "{err}");
            assert!(!err.contains("TOKEN"), "{err}");
        }
    }

    /// FND-51: a receiver could send the event on, to an address inside the network.
    #[tokio::test]
    async fn a_redirect_is_not_followed() {
        let elsewhere = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let line: &'static str = Box::leak(
            format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{}/",
                elsewhere.local_addr().unwrap()
            )
            .into_boxed_str(),
        );
        let recorder = std::sync::Arc::new(tokio::sync::Mutex::new(None));
        let addr = start_oneshot_server(line, recorder).await;
        let err =
            WebhookEventPublisher::new(format!("http://{addr}/hook"), None, Duration::from_secs(5))
                .unwrap()
                .publish(DomainEvent::new("PatientCreated", json!({})))
                .await
                .unwrap_err();
        assert!(matches!(err, Error::DeliveryDeferred { .. }), "{err:?}");
        let asked = tokio::time::timeout(Duration::from_millis(200), elsewhere.accept()).await;
        assert!(asked.is_err(), "nothing connected to the other address");
    }
}
