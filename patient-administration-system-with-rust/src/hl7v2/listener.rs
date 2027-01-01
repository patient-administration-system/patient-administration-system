//! TCP listener that accepts MLLP-framed HL7 v2 messages and dispatches
//! them to the existing HTTP handlers via `tower::ServiceExt::oneshot`.
//!
//! Design: zero handler refactoring. The listener inspects the message
//! type, picks the right `/api/hl7/v2/...` endpoint, builds a synthetic
//! request, and hands it to the router. The response body is the ACK
//! envelope, which the listener writes back in MLLP framing.

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tower::ServiceExt;

use crate::hl7v2::mllp::Frame;

use crate::hl7v2::{mllp, parse_message};
use crate::{Error, Result};

use crate::hl7v2::routing::message_type;

/// Whether this process's MLLP listener is taking connections, for `GET /api/health` (NFR-34).
static LISTENER_STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(OFF);
const OFF: u8 = 0;
const ACCEPTING: u8 = 1;
const STOPPED: u8 = 2;

/// `off` (no listener in this process), `accepting`, or `stopped` (it was started and is no longer taking
/// connections: the bind or an accept failed).
pub fn listener_state() -> &'static str {
    match LISTENER_STATE.load(std::sync::atomic::Ordering::Relaxed) {
        ACCEPTING => "accepting",
        STOPPED => "stopped",
        _ => "off",
    }
}

fn set_state(state: u8) {
    LISTENER_STATE.store(state, std::sync::atomic::Ordering::Relaxed);
}

/// How the MLLP listener takes connections (NFR-31, HUB-3).
#[derive(Clone)]
pub struct MllpOptions {
    /// TLS, when a certificate and key are configured; plain TCP otherwise.
    pub tls: Option<Arc<rustls::ServerConfig>>,
    /// A connection with no frame for this long is closed (`PAS_HL7_IDLE_SECONDS`, default 30).
    pub idle: Duration,
    /// Connections open at once; one more is closed at once (`PAS_HL7_MAX_CONNECTIONS`, default 64).
    pub max_connections: usize,
}

impl Default for MllpOptions {
    fn default() -> Self {
        Self {
            tls: None,
            idle: Duration::from_secs(30),
            max_connections: 64,
        }
    }
}

impl MllpOptions {
    /// From the environment. TLS needs both `PAS_HL7_TLS_CERT_FILE` and `PAS_HL7_TLS_KEY_FILE`; one without the
    /// other is an error, so the server refuses to start rather than listen in plain text by mistake.
    /// `PAS_HL7_TLS_CLIENT_CA_FILE` also asks each sender for a certificate signed by that CA.
    pub fn from_env() -> Result<Self> {
        use crate::config::env;
        Self::from_settings(
            env::text("PAS_HL7_TLS_CERT_FILE"),
            env::text("PAS_HL7_TLS_KEY_FILE"),
            env::text("PAS_HL7_TLS_CLIENT_CA_FILE"),
            Duration::from_secs(env::count::<u64>("PAS_HL7_IDLE_SECONDS")?),
            env::count::<usize>("PAS_HL7_MAX_CONNECTIONS")?,
        )
    }

    /// [`Self::from_env`] from the values themselves: file paths for the certificate, key and client CA.
    pub fn from_settings(
        cert: Option<String>,
        key: Option<String>,
        client_ca: Option<String>,
        idle: Duration,
        max_connections: usize,
    ) -> Result<Self> {
        let read = |name: &str, path: &str| {
            std::fs::read(path).map_err(|e| Error::config(format!("{name}={path:?}: {e}")))
        };
        let tls = match (cert, key) {
            (None, None) => {
                if client_ca.is_some() {
                    return Err(Error::config(
                        "PAS_HL7_TLS_CLIENT_CA_FILE needs PAS_HL7_TLS_CERT_FILE and PAS_HL7_TLS_KEY_FILE",
                    ));
                }
                None
            }
            (Some(cert), Some(key)) => {
                let ca = match &client_ca {
                    Some(path) => Some(read("PAS_HL7_TLS_CLIENT_CA_FILE", path)?),
                    None => None,
                };
                Some(Arc::new(tls_server_config(
                    &read("PAS_HL7_TLS_CERT_FILE", &cert)?,
                    &read("PAS_HL7_TLS_KEY_FILE", &key)?,
                    ca.as_deref(),
                )?))
            }
            _ => {
                return Err(Error::config(
                    "PAS_HL7_TLS_CERT_FILE and PAS_HL7_TLS_KEY_FILE must be set together",
                ));
            }
        };
        Ok(Self {
            tls,
            idle,
            max_connections,
        })
    }
}

/// Refuse a listener that would take messages from anyone (NFR-53). MLLP carries no bearer token, so the settings that
/// protect the HTTP routes do not cover it: what says who may send is the client certificate, or a network that lets
/// nobody else reach the port, which only the operator can know (`allowed`).
pub fn check_senders(bind: &str, client_ca: bool, allowed: bool) -> Result<()> {
    let host = bind.rsplit_once(':').map_or(bind, |(host, _)| host);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let here = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback());
    if here || client_ca {
        return Ok(());
    }
    if allowed {
        tracing::warn!(target: "pas::hl7v2::mllp", "the HL7 listener on {bind} takes messages from anyone who can reach it (PAS_HL7_ALLOW_UNVERIFIED_SENDERS)");
        return Ok(());
    }
    Err(Error::config(format!(
        "the HL7 listener on {bind} would take messages from anyone who can reach it. Set \
         PAS_HL7_TLS_CLIENT_CA_FILE with PAS_HL7_TLS_CERT_FILE and PAS_HL7_TLS_KEY_FILE, or \
         PAS_HL7_ALLOW_UNVERIFIED_SENDERS=true where the network lets only known senders reach it"
    )))
}

/// A rustls server configuration from PEM: the certificate chain, its private key, and optionally the CA a
/// sender's certificate must chain to. The provider is [`crate::tls::provider`]: a sender that offers
/// `X25519MLKEM768` gets it, and one that offers only a classical group still connects (NFR-39).
pub fn tls_server_config(
    cert_pem: &[u8],
    key_pem: &[u8],
    client_ca_pem: Option<&[u8]>,
) -> Result<rustls::ServerConfig> {
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer};
    let bad =
        |what: &str, e: &dyn std::fmt::Display| Error::config(format!("MLLP TLS {what}: {e}"));
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem)
        .collect::<std::result::Result<_, _>>()
        .map_err(|e| bad("certificate", &e))?;
    if certs.is_empty() {
        return Err(Error::config(
            "MLLP TLS certificate: no certificate in the file",
        ));
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|e| bad("key", &e))?;
    let provider = Arc::new(crate::tls::provider());
    let builder = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| bad("protocol versions", &e))?;
    let builder = match client_ca_pem {
        None => builder.with_no_client_auth(),
        Some(ca_pem) => {
            let mut roots = rustls::RootCertStore::empty();
            for ca in CertificateDer::pem_slice_iter(ca_pem) {
                roots
                    .add(ca.map_err(|e| bad("client CA", &e))?)
                    .map_err(|e| bad("client CA", &e))?;
            }
            let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
                Arc::new(roots),
                provider,
            )
            .build()
            .map_err(|e| bad("client CA", &e))?;
            builder.with_client_cert_verifier(verifier)
        }
    };
    builder
        .with_single_cert(certs, key)
        .map_err(|e| bad("certificate and key", &e))
}

/// The first wait after a failed accept; it doubles with each one, up to [`ACCEPT_WAIT_MOST`].
const ACCEPT_WAIT_FIRST: Duration = Duration::from_millis(100);
const ACCEPT_WAIT_MOST: Duration = Duration::from_secs(5);

/// The next connection, or `None` when `quiet` is given and that long has gone by with nobody calling.
async fn next_of(
    listener: &mut impl Accept,
    quiet: Option<Duration>,
) -> Option<std::io::Result<(TcpStream, std::net::SocketAddr)>> {
    match quiet {
        None => Some(listener.next().await),
        Some(quiet) => tokio::time::timeout(quiet, listener.next()).await.ok(),
    }
}

/// Where connections come from: the socket, or a test that makes it fail.
trait Accept: Send {
    fn next(
        &mut self,
    ) -> impl Future<Output = std::io::Result<(TcpStream, std::net::SocketAddr)>> + Send;
}

impl Accept for TcpListener {
    async fn next(&mut self) -> std::io::Result<(TcpStream, std::net::SocketAddr)> {
        self.accept().await
    }
}

/// MLLP TCP server. Owns a clone of the axum router and accepts connections
/// in a loop; each connection runs on its own tokio task and may carry
/// multiple frames.
pub struct MllpServer {
    router: Router,
    options: MllpOptions,
    /// Says when to stop.
    stop: watch::Receiver<bool>,
}

impl MllpServer {
    pub fn new(router: Router) -> Self {
        Self {
            router,
            options: MllpOptions::default(),
            stop: watch::channel(false).1,
        }
    }

    /// The same server, which ends when `stop` says so: it takes no new connection, answers the message in hand on each
    /// open one ([`crate::in_hand`]) and closes it (NFR-51).
    pub fn with_stop(mut self, stop: watch::Receiver<bool>) -> Self {
        self.stop = stop;
        self
    }

    /// The same server with `options` (TLS, idle timeout, connection cap).
    pub fn with_options(mut self, options: MllpOptions) -> Self {
        self.options = options;
        self
    }

    /// Bind and accept connections until told to stop. An error is returned only when the address cannot be bound: a
    /// connection that fails is logged and dropped, and so is a failed accept.
    pub async fn serve(self, bind: &str) -> Result<()> {
        let listener = TcpListener::bind(bind).await.map_err(|e| {
            set_state(STOPPED);
            Error::Streaming(format!("MLLP bind {bind}: {e}"))
        })?;
        tracing::info!(target: "pas::hl7v2::mllp", tls = self.options.tls.is_some(), "MLLP listener bound on {bind}");
        self.serve_listener(listener).await
    }

    /// Accept on a listener already bound (the tests bind port 0).
    pub async fn serve_listener(self, listener: TcpListener) -> Result<()> {
        self.accept_from(listener).await
    }

    /// Accept until told to stop. An accept fails when the process has no file descriptor left, or the sender has already gone.
    /// Neither lasts, so it is tried again, and health says `stopped` until it works (FND-155).
    async fn accept_from(self, mut listener: impl Accept) -> Result<()> {
        set_state(ACCEPTING);
        let mut wait = None;
        let slots = Arc::new(tokio::sync::Semaphore::new(
            self.options.max_connections.max(1),
        ));
        let acceptor = self
            .options
            .tls
            .clone()
            .map(tokio_rustls::TlsAcceptor::from);
        let idle = self.options.idle;
        let mut stop = self.stop.clone();
        loop {
            let next = tokio::select! {
                biased;
                () = crate::in_hand::told(&mut stop) => {
                    set_state(STOPPED);
                    tracing::info!(target: "pas::hl7v2::mllp", "MLLP listener stopped");
                    return Ok(());
                }
                next = next_of(&mut listener, wait.map(|_: Duration| ACCEPT_WAIT_MOST)) => next,
            };
            let Some(next) = next else {
                // Nobody called, and nothing failed either: it is waiting as it should.
                wait = None;
                set_state(ACCEPTING);
                continue;
            };
            let (sock, peer) = match next {
                Ok(v) => {
                    if wait.take().is_some() {
                        set_state(ACCEPTING);
                        tracing::info!(target: "pas::hl7v2::mllp", "taking connections again");
                    }
                    v
                }
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted => {
                    tracing::debug!(target: "pas::hl7v2::mllp", "a sender left before it was answered: {e}");
                    continue;
                }
                Err(e) => {
                    set_state(STOPPED);
                    let pause = wait.unwrap_or(ACCEPT_WAIT_FIRST);
                    tracing::error!(target: "pas::hl7v2::mllp", "accept: {e}; next try in {pause:?}");
                    tokio::time::sleep(pause).await;
                    wait = Some(
                        pause
                            .checked_mul(2)
                            .unwrap_or(ACCEPT_WAIT_MOST)
                            .min(ACCEPT_WAIT_MOST),
                    );
                    continue;
                }
            };
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                tracing::warn!(target: "pas::hl7v2::mllp", "{peer}: refused, {} connections already open", self.options.max_connections);
                drop(sock);
                continue;
            };
            tracing::debug!(target: "pas::hl7v2::mllp", "new MLLP connection from {peer}");
            let router = self.router.clone();
            let acceptor = acceptor.clone();
            let stop = self.stop.clone();
            tokio::spawn(async move {
                let _slot = slot;
                let result = match acceptor {
                    None => handle_connection(sock, router, idle, stop).await,
                    Some(acceptor) => match tokio::time::timeout(idle, acceptor.accept(sock)).await
                    {
                        Ok(Ok(tls)) => {
                            let group = tls.get_ref().1.negotiated_key_exchange_group();
                            crate::metrics::mllp_tls_handshake(group.map(|g| g.name()));
                            handle_connection(tls, router, idle, stop).await
                        }
                        Ok(Err(e)) => Err(Error::Streaming(format!("TLS handshake: {e}"))),
                        Err(_) => Err(Error::Streaming("TLS handshake timed out".into())),
                    },
                };
                if let Err(e) = result {
                    tracing::warn!(target: "pas::hl7v2::mllp", "{peer} connection: {e}");
                }
            });
        }
    }
}

/// How much of a too-long message is read and dropped after its refusal, so that the sender reads the refusal.
const MAX_DRAIN_BYTES: usize = 8 * 1024 * 1024;

/// The longest answer of ours that is sent. A batch is answered with a line for each of its messages.
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;

/// Read frames from one connection until it closes, goes idle for `idle`, or sends something that is not
/// MLLP; for each frame, dispatch and write the ACK back as a fresh MLLP frame. An oversize frame is answered
/// with an AE and the connection closed, as the stream cannot be read past it. Told to stop, it reads no more: a message
/// that had not all arrived was not taken, and has no answer, so its sender sends it again.
async fn handle_connection<S>(
    stream: S,
    router: Router,
    idle: Duration,
    mut stop: watch::Receiver<bool>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (rd, mut wr) = tokio::io::split(stream);
    // Buffered: the frame reader takes one byte at a time, which unbuffered is one system call per byte, so a
    // 1 MiB message took long enough on a busy server to run into the idle timeout.
    let mut rd = tokio::io::BufReader::with_capacity(64 * 1024, rd);
    loop {
        let read = tokio::select! {
            biased;
            () = crate::in_hand::told(&mut stop) => return Ok(()),
            read = tokio::time::timeout(idle, mllp::read_frame_checked(&mut rd)) => read,
        };
        let frame = match read {
            Err(_) => {
                tracing::debug!(target: "pas::hl7v2::mllp", "idle for {idle:?}; closed");
                return Ok(());
            }
            Ok(result) => result?,
        };
        match frame {
            Frame::Message(f) => {
                let _in_hand = crate::in_hand::begin();
                let ack = dispatch_frame(&router, &f).await;
                mllp::write_frame(&mut wr, ack.as_bytes()).await?;
            }
            Frame::Closed => return Ok(()),
            Frame::NotMllp => {
                tracing::debug!(target: "pas::hl7v2::mllp", "not MLLP; closed");
                return Ok(());
            }
            Frame::TooLarge => {
                let ack = crate::hl7v2::ack::ack_to(
                    &crate::hl7v2::ack::Inbound::unknown(),
                    crate::hl7v2::AckCode::AppError,
                    Some("message too large"),
                );
                mllp::write_frame(&mut wr, ack.as_bytes()).await?;
                // Close gently: stop writing, then read and drop what the sender is still sending (at most a
                // few MiB, for at most the idle time). Closing with unread input makes TCP reset the
                // connection, which can throw away the AE before the sender reads it.
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let _ = wr.shutdown().await;
                let mut sink = [0u8; 8192];
                let mut left = MAX_DRAIN_BYTES;
                let _ = tokio::time::timeout(idle, async {
                    while left > 0 {
                        match rd.read(&mut sink).await {
                            Ok(0) | Err(_) => break,
                            // Reading more than the budget leaves none of it.
                            Ok(n) => left = left.checked_sub(n).unwrap_or(0),
                        }
                    }
                })
                .await;
                return Ok(());
            }
        }
    }
}

/// Decide which HTTP endpoint to route a frame to, call the router, and
/// return the response body (which is the ACK envelope).
async fn dispatch_frame(router: &Router, frame: &[u8]) -> String {
    let body_str = match crate::hl7v2::charset::decode(frame) {
        Ok(text) => text.into_owned(),
        Err(no) => return no.ack,
    };
    // Only the redacted text is ever logged (NFR-33): the header, with every other field masked.
    tracing::debug!(target: "pas::hl7v2::mllp", message = %crate::hl7v2::redact::redact(&body_str), "MLLP frame");
    // Every ACK this listener builds itself answers the message it got (NFR-31), when it can be read.
    let inbound = || {
        parse_message(&body_str)
            .map(|m| crate::hl7v2::ack::Inbound::of(&m))
            .unwrap_or_else(|_| crate::hl7v2::ack::Inbound::unknown())
    };
    let Some(path) = route_for_payload(&body_str) else {
        return crate::hl7v2::ack::ack_to(
            &inbound(),
            crate::hl7v2::AckCode::Reject,
            Some("unsupported message type"),
        );
    };
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/hl7-v2")
        .header("x-user-id", "mllp")
        .body(Body::from(body_str.clone()));
    // A failure here is ours, not the sender's: AE, so it is sent again, and no internal text in MSA-3.
    let internal = |what: &str| {
        tracing::error!(target: "pas::hl7v2::mllp", "{what} for {path}");
        crate::hl7v2::ack::ack_to(
            &inbound(),
            crate::hl7v2::AckCode::AppError,
            Some("internal error; send again"),
        )
    };
    let Ok(req) = req else {
        return internal("could not build the request");
    };
    let resp = match router.clone().oneshot(req).await {
        Ok(r) => r,
        Err(e) => return internal(&format!("router oneshot: {e}")),
    };
    let status = resp.status();
    if !status.is_success() {
        return internal(&format!("unexpected HTTP status {}", status.as_u16()));
    }
    let bytes = match axum::body::to_bytes(resp.into_body(), MAX_ANSWER_BYTES).await {
        Ok(b) => b,
        Err(e) => return internal(&format!("read response: {e}")),
    };
    match String::from_utf8(bytes.to_vec()) {
        Ok(s) if s.starts_with("MSH|") || s.starts_with("BHS|") || s.starts_with("FHS|") => s,
        Ok(_) => internal("non-HL7 response"),
        Err(_) => internal("non-UTF-8 response"),
    }
}

/// Pick the `/api/hl7/v2/<X>` endpoint for the given payload. If the payload
/// fails to parse, the patient endpoint will return an AR, as it would over
/// plain HTTP. A message type the PAS does not handle is `None`: it is
/// refused with an AR, never treated as an add-person (as it was until
/// 2026-11-17).
fn route_for_payload(body: &str) -> Option<&'static str> {
    // FHS/BHS-prefixed payloads carry a batch envelope; route them to the
    // batch endpoint, which dispatches each contained message internally.
    if crate::hl7v2::looks_like_batch(body) {
        return Some("/api/hl7/v2/batch");
    }
    let msg = match parse_message(body) {
        Ok(m) => m,
        Err(_) => return Some("/api/hl7/v2/patient"),
    };
    let (code, event) = message_type(&msg);
    crate::hl7v2::routing::path_for(&code, &event)
}

/// Public entry-point usable in tests: dispatch one MLLP frame end-to-end
/// against any `AsyncRead + AsyncWrite` pair. Useful for in-process round-
/// trip tests that don't want to bind a real socket.
pub async fn handle_one_frame<RW>(stream: &mut RW, router: Router) -> Result<()>
where
    RW: AsyncRead + AsyncWrite + Unpin,
{
    let frame = match mllp::read_frame(stream).await? {
        Some(f) => f,
        None => return Ok(()),
    };
    let ack = dispatch_frame(&router, &frame).await;
    mllp::write_frame(stream, ack.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_route_for_payload_a01() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A01|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/admit"));
    }

    #[test]
    fn test_route_for_payload_a02() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A02|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/transfer"));
    }

    #[test]
    fn test_route_for_payload_a03() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A03|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/discharge"));
    }

    #[test]
    fn test_route_for_payload_a04() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A04|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/register"));
    }

    #[test]
    fn test_route_for_payload_a05() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A05|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/pre-admit"));
    }

    #[test]
    fn test_route_for_payload_a06() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A06|X|P|2.5\r";
        assert_eq!(
            route_for_payload(body),
            Some("/api/hl7/v2/change-to-inpatient")
        );
    }

    #[test]
    fn test_route_for_payload_a07() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A07|X|P|2.5\r";
        assert_eq!(
            route_for_payload(body),
            Some("/api/hl7/v2/change-to-outpatient")
        );
    }

    #[test]
    fn test_route_for_payload_a38() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A38|X|P|2.5\r";
        assert_eq!(
            route_for_payload(body),
            Some("/api/hl7/v2/cancel-pre-admit")
        );
    }

    #[test]
    fn test_route_for_payload_a21() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A21|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/leave-start"));
    }

    #[test]
    fn test_route_for_payload_a22() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A22|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/leave-end"));
    }

    #[test]
    fn test_route_for_payload_a23() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A23|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/delete-patient"));
    }

    #[test]
    fn test_route_for_payload_a28_defaults_to_patient() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A28|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/patient"));
    }

    #[test]
    fn test_route_for_payload_a08() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A08|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/update"));
    }

    #[test]
    fn test_route_for_payload_a11() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A11|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/cancel-admit"));
    }

    #[test]
    fn test_route_for_payload_a12() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A12|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/cancel-transfer"));
    }

    #[test]
    fn test_route_for_payload_a13() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A13|X|P|2.5\r";
        assert_eq!(
            route_for_payload(body),
            Some("/api/hl7/v2/cancel-discharge")
        );
    }

    #[test]
    fn test_route_for_payload_a40() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||ADT^A40|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/merge"));
    }

    #[test]
    fn test_route_for_payload_dft_p03() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||DFT^P03|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/dft"));
    }

    #[test]
    fn test_route_for_payload_mfn_m02() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||MFN^M02|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/mfn-staff"));
    }

    #[test]
    fn test_route_for_payload_mfn_m05() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||MFN^M05|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/mfn-location"));
    }

    #[test]
    fn test_route_for_payload_siu_s12() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||SIU^S12|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/schedule-book"));
    }

    #[test]
    fn test_route_for_payload_siu_s15() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||SIU^S15|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/schedule-cancel"));
    }

    #[test]
    fn test_route_for_payload_siu_s13() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||SIU^S13|X|P|2.5\r";
        assert_eq!(
            route_for_payload(body),
            Some("/api/hl7/v2/schedule-reschedule")
        );
    }

    #[test]
    fn test_route_for_payload_siu_s14() {
        let body = "MSH|^~\\&|S|F|R|F|20260523120000||SIU^S14|X|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/schedule-modify"));
    }

    #[test]
    fn test_route_for_payload_unsupported_types_are_refused_not_added_as_people() {
        // Until 2026-11-17 these fell back to /patient, which has no type check, so a message of any
        // type with a PID made a person. Now the listener answers AR itself.
        for t in ["SIU^S18", "ORU^R01", "ADT^A99"] {
            let body = format!("MSH|^~\\&|S|F|R|F|20260523120000||{t}|X|P|2.5\rPID|1||MRN-1\r");
            assert_eq!(route_for_payload(&body), None, "{t}");
        }
    }

    #[test]
    fn test_route_for_payload_bhs_routes_to_batch() {
        let body = "BHS|^~\\&|S|F|R|F|20260523120000||BATCH-1|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/batch"));
    }

    #[test]
    fn test_route_for_payload_fhs_routes_to_batch() {
        let body = "FHS|^~\\&|S|F|R|F|20260523120000||FILE-1|P|2.5\r";
        assert_eq!(route_for_payload(body), Some("/api/hl7/v2/batch"));
    }

    #[test]
    fn test_route_for_payload_garbage_routes_to_patient() {
        assert_eq!(route_for_payload("not-v2"), Some("/api/hl7/v2/patient"));
    }

    fn fixture_path(name: &str) -> String {
        format!("{}/tests/fixtures/tls/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn the_message_type_is_msh_9_or_empty() {
        let m = parse_message("MSH|^~\\&|S|F|R|F|20261117||ADT^A01|X|P|2.5\rPID|1\r").unwrap();
        assert_eq!(message_type(&m), ("ADT".to_string(), "A01".to_string()));
        let no_event = parse_message("MSH|^~\\&|S|F|R|F|20261117||ACK|X|P|2.5\r").unwrap();
        assert_eq!(message_type(&no_event), ("ACK".to_string(), String::new()));
        assert!(
            parse_message("PID|1\r").is_err(),
            "a message must start with MSH"
        );
    }

    #[test]
    fn the_listener_reports_off_until_it_is_started() {
        // The state is process-wide; only the names are checked, in the order a listener goes through them.
        for (state, name) in [(ACCEPTING, "accepting"), (STOPPED, "stopped"), (OFF, "off")] {
            set_state(state);
            assert_eq!(listener_state(), name);
        }
    }

    /// FND-155: one accept that failed, for want of a file descriptor, ended HL7 intake until a restart.
    #[tokio::test]
    async fn the_listener_goes_on_after_accepts_that_fail() {
        struct Failing(Vec<std::io::Error>, TcpListener);
        impl Accept for Failing {
            async fn next(&mut self) -> std::io::Result<(TcpStream, std::net::SocketAddr)> {
                match self.0.pop() {
                    Some(e) => Err(e),
                    None => self.1.accept().await,
                }
            }
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let too_many = || std::io::Error::other("too many open files");
        let failing = Failing(
            vec![
                too_many(),
                std::io::ErrorKind::ConnectionAborted.into(),
                too_many(),
            ],
            listener,
        );
        let server = tokio::spawn(MllpServer::new(Router::new()).accept_from(failing));
        let mut sender = TcpStream::connect(addr).await.unwrap();
        mllp::write_frame(
            &mut sender,
            b"MSH|^~\\&|S|F|R|F|20261117||XYZ^X99|M1|P|2.5\r",
        )
        .await
        .unwrap();
        let answer = tokio::time::timeout(
            Duration::from_secs(10),
            mllp::read_frame_checked(&mut sender),
        )
        .await
        .expect("an answer");
        assert!(matches!(answer, Ok(Frame::Message(_))));
        assert!(!server.is_finished());
        server.abort();
    }

    /// After a failure it listens for a while to see whether accepts work again; then it waits for a caller as before.
    #[tokio::test]
    async fn once_accepts_work_again_the_listener_waits_without_a_limit() {
        struct FailsOnce(Arc<std::sync::atomic::AtomicUsize>);
        impl Accept for FailsOnce {
            async fn next(&mut self) -> std::io::Result<(TcpStream, std::net::SocketAddr)> {
                match self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                    0 => Err(std::io::Error::other("too many open files")),
                    _ => std::future::pending().await,
                }
            }
        }
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server = MllpServer::new(Router::new()).accept_from(FailsOnce(asked.clone()));
        let longer = ACCEPT_WAIT_MOST + ACCEPT_WAIT_FIRST + Duration::from_secs(1);
        assert!(tokio::time::timeout(longer, server).await.is_err());
        // The one that failed, the one with a limit, and the one that waits.
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    /// FND-156: told to stop, it takes nobody new, answers the message in hand and closes the lines that are open.
    #[tokio::test]
    async fn told_to_stop_it_answers_what_it_has_and_takes_no_more() {
        let slow = Router::new().fallback(|| async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            "MSH|^~\\&|PAS\rMSA|AA|M1\r"
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (say, stop) = watch::channel(false);
        let server = tokio::spawn(
            MllpServer::new(slow)
                .with_stop(stop)
                .serve_listener(listener),
        );
        let mut busy = TcpStream::connect(addr).await.unwrap();
        let mut quiet = TcpStream::connect(addr).await.unwrap();
        mllp::write_frame(&mut busy, b"MSH|^~\\&|S|F|R|F|20261117||ADT^A08|M1|P|2.5\r")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        say.send(true).unwrap();
        let soon = Duration::from_secs(5);
        assert!(
            tokio::time::timeout(soon, server)
                .await
                .unwrap()
                .unwrap()
                .is_ok()
        );
        let answer = tokio::time::timeout(soon, mllp::read_frame(&mut busy)).await;
        let answer = String::from_utf8(answer.unwrap().unwrap().unwrap()).unwrap();
        assert!(answer.contains("MSA|AA|M1"), "{answer}");
        let closed = tokio::time::timeout(soon, mllp::read_frame(&mut quiet)).await;
        assert!(closed.unwrap().unwrap().is_none());
        crate::in_hand::finished().await;
        assert!(TcpStream::connect(addr).await.is_err());
    }

    /// NFR-53: only the operator can know that the network says who sends.
    #[test]
    fn a_listener_open_to_the_network_must_know_its_senders() {
        for bind in [
            "127.0.0.1:2575",
            "localhost:2575",
            "[::1]:2575",
            "[::ffff:127.0.0.1]:2575",
        ] {
            assert!(check_senders(bind, false, false).is_ok(), "{bind}");
        }
        for bind in [
            "0.0.0.0:2575",
            "[::]:2575",
            "10.0.0.5:2575",
            "pas.example:2575",
            "2575",
            "",
        ] {
            let e = check_senders(bind, false, false).unwrap_err().to_string();
            assert!(e.contains("PAS_HL7_TLS_CLIENT_CA_FILE"), "{bind}: {e}");
            assert!(check_senders(bind, true, false).is_ok(), "{bind}");
            assert!(check_senders(bind, false, true).is_ok(), "{bind}");
        }
    }

    #[test]
    fn settings_without_tls_are_plain_and_a_client_ca_alone_is_refused() {
        let o = MllpOptions::from_settings(None, None, None, Duration::from_secs(7), 3).unwrap();
        assert!(o.tls.is_none());
        assert_eq!((o.idle, o.max_connections), (Duration::from_secs(7), 3));
        let d = MllpOptions::default();
        assert_eq!((d.idle, d.max_connections), (Duration::from_secs(30), 64));
        let e = MllpOptions::from_settings(None, None, Some(fixture_path("ca.pem")), d.idle, 1);
        assert!(e.is_err(), "a client CA needs a certificate and key");
    }

    #[test]
    fn a_certificate_without_a_key_or_a_file_that_cannot_be_read_stops_start_up() {
        let (cert, key, ca) = (
            fixture_path("server.pem"),
            fixture_path("server.key"),
            fixture_path("ca.pem"),
        );
        let idle = Duration::from_secs(1);
        assert!(MllpOptions::from_settings(Some(cert.clone()), None, None, idle, 1).is_err());
        assert!(MllpOptions::from_settings(None, Some(key.clone()), None, idle, 1).is_err());
        for (c, k, a) in [
            ("/no/such/cert", key.as_str(), None),
            (cert.as_str(), "/no/such/key", None),
            (cert.as_str(), key.as_str(), Some("/no/such/ca")),
        ] {
            let r = MllpOptions::from_settings(
                Some(c.into()),
                Some(k.into()),
                a.map(String::from),
                idle,
                1,
            );
            assert!(r.is_err(), "{c} {k} {a:?}");
        }
        let ok = MllpOptions::from_settings(Some(cert), Some(key), Some(ca), idle, 2).unwrap();
        assert!(ok.tls.is_some());
    }

    #[test]
    fn a_tls_configuration_refuses_pem_that_is_not_a_certificate_or_a_key() {
        let cert = std::fs::read(fixture_path("server.pem")).unwrap();
        let key = std::fs::read(fixture_path("server.key")).unwrap();
        assert!(
            tls_server_config(b"", &key, None).is_err(),
            "no certificate"
        );
        assert!(tls_server_config(&cert, b"not a key", None).is_err());
        assert!(
            tls_server_config(&cert, &key, Some(b"garbage")).is_err(),
            "a client CA file with no certificate in it trusts nobody"
        );
        let other_key = std::fs::read(fixture_path("client.key")).unwrap();
        assert!(
            tls_server_config(&cert, &other_key, None).is_err(),
            "a key that is not the certificate's"
        );
    }

    #[tokio::test]
    async fn one_frame_is_answered_and_a_closed_stream_is_not_an_error() {
        let router = Router::new();
        let (mut client, mut server) = tokio::io::duplex(8192);
        let msg = "MSH|^~\\&|S|F|R|F|20261117||ZZZ^Z01|MSG-1|P|2.5\r";
        mllp::write_frame(&mut client, msg.as_bytes())
            .await
            .unwrap();
        handle_one_frame(&mut server, router.clone()).await.unwrap();
        let ack = mllp::read_frame(&mut client).await.unwrap().unwrap();
        let ack = String::from_utf8(ack).unwrap();
        assert!(ack.contains("MSA|A"), "an ACK of some kind: {ack}");
        drop(client);
        let (client2, mut server2) = tokio::io::duplex(64);
        drop(client2);
        handle_one_frame(&mut server2, router).await.unwrap();
    }

    fn written(name: &str, bytes: &[u8]) -> String {
        let path = std::env::temp_dir().join(format!("pas-mllp-{}-{name}", uuid::Uuid::new_v4()));
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn mllp_options_from_the_environment_listen_in_plain_text_when_no_tls_is_set() {
        let o = MllpOptions::from_env().expect("nothing set is plain text");
        assert!(o.tls.is_none());
        assert_eq!(o.idle, Duration::from_secs(30));
        assert_eq!(o.max_connections, 64);
    }

    #[test]
    fn mllp_tls_settings_must_come_as_a_pair_and_point_at_real_files() {
        let idle = Duration::from_secs(5);
        let settings = |cert: Option<&str>, key: Option<&str>, ca: Option<&str>| {
            MllpOptions::from_settings(
                cert.map(String::from),
                key.map(String::from),
                ca.map(String::from),
                idle,
                4,
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        };
        let a_file = written("x.pem", b"not a pem");
        // One without the other, and a client CA without a certificate, refuse to start.
        for (cert, key, ca) in [
            (Some(a_file.as_str()), None, None),
            (None, Some(a_file.as_str()), None),
            (None, None, Some(a_file.as_str())),
        ] {
            let e = settings(cert, key, ca).unwrap_err();
            assert!(e.contains("PAS_HL7_TLS"), "{e}");
        }
        // A path that does not exist names the setting.
        let e = settings(Some("/no/such/cert.pem"), Some(a_file.as_str()), None).unwrap_err();
        assert!(e.contains("PAS_HL7_TLS_CERT_FILE"), "{e}");
        let e = settings(Some(a_file.as_str()), Some("/no/such/key.pem"), None).unwrap_err();
        assert!(e.contains("PAS_HL7_TLS_KEY_FILE"), "{e}");
        let e = settings(
            Some(a_file.as_str()),
            Some(a_file.as_str()),
            Some("/no/such/ca.pem"),
        )
        .unwrap_err();
        assert!(e.contains("PAS_HL7_TLS_CLIENT_CA_FILE"), "{e}");
        // A file with no certificate in it, or no key, is refused with what was wrong.
        let e = settings(Some(a_file.as_str()), Some(a_file.as_str()), None).unwrap_err();
        assert!(e.contains("no certificate in the file"), "{e}");
        let e = tls_server_config(
            b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
            b"nothing",
            None,
        )
        .map(|_| ())
        .unwrap_err()
        .to_string();
        assert!(e.contains("MLLP TLS"), "{e}");
    }

    #[tokio::test]
    async fn dispatch_frame_turns_non_2xx_or_json_into_an_hl7_ae_ack() {
        let auth_rejecting = axum::Router::new().route(
            "/api/hl7/v2/admit",
            axum::routing::post(|| async {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    r#"{"type":"about:blank","status":401,"code":"unauthorized"}"#,
                )
            }),
        );
        let msg = b"MSH|^~\\&|SEND|FAC|PAS|HOSP|20261130120000||ADT^A01|MSG1|P|2.5\rPID|1||12345^^^HOSP^MR||Doe^Jane";
        let ack = dispatch_frame(&auth_rejecting, msg).await;
        assert!(ack.starts_with("MSH|"), "must be HL7 ACK, got: {ack}");
        assert!(ack.contains("MSA|AE|MSG1|"), "must be AE ACK, got: {ack}");
        assert!(
            !ack.contains("about:blank"),
            "must never return JSON: {ack}"
        );

        // Non-HL7 200 body and non-UTF-8 200 body both become AE ACKs.
        let bad_bodies = axum::Router::new()
            .route(
                "/api/hl7/v2/admit",
                axum::routing::post(|| async { "plain text not HL7" }),
            )
            .route(
                "/api/hl7/v2/discharge",
                axum::routing::post(|| async { vec![0xffu8, 0xfeu8] }),
            );
        let ack_non_hl7 = dispatch_frame(&bad_bodies, msg).await;
        assert!(ack_non_hl7.contains("MSA|AE|MSG1|"), "{ack_non_hl7}");

        let disch = b"MSH|^~\\&|SEND|FAC|PAS|HOSP|20261130120000||ADT^A03|MSG2|P|2.5\rPID|1||12345";
        let ack_non_utf8 = dispatch_frame(&bad_bodies, disch).await;
        assert!(ack_non_utf8.contains("MSA|AE|MSG2|"), "{ack_non_utf8}");

        // Unsupported message type becomes an AR ACK.
        let unsupported = b"MSH|^~\\&|SEND|FAC|PAS|HOSP|20261130120000||ORM^O01|MSG3|P|2.5";
        let ack_ar = dispatch_frame(&bad_bodies, unsupported).await;
        assert!(ack_ar.contains("MSA|AR|MSG3|"), "{ack_ar}");

        // Valid HL7 ACK passes through unchanged; invalid MSH falls back to unknown inbound.
        let ok_router = axum::Router::new().route(
            "/api/hl7/v2/admit",
            axum::routing::post(|| async {
                "MSH|^~\\&|PAS|HOSP|SEND|FAC|20261130120001||ACK^A01|A1|P|2.5\rMSA|AA|MSG1"
            }),
        );
        let ack_aa = dispatch_frame(&ok_router, msg).await;
        assert!(ack_aa.contains("MSA|AA|MSG1"), "{ack_aa}");
        let garbage_ack = dispatch_frame(&ok_router, b"NOT_AN_HL7_MESSAGE").await;
        assert!(garbage_ack.contains("MSA|AE|"), "{garbage_ack}");
    }

    #[test]
    fn the_sizes_are_what_they_are_said_to_be() {
        assert_eq!(mllp::MAX_FRAME_BYTES, 1_048_576);
        assert_eq!(MAX_ANSWER_BYTES, 4_194_304);
        assert_eq!(MAX_DRAIN_BYTES, 8_388_608);
    }

    /// The rest of a message that is too long is read, up to a limit, so that closing does not lose the refusal.
    #[tokio::test]
    async fn the_rest_of_a_message_that_is_too_long_is_dropped_up_to_a_limit() {
        use tokio::io::AsyncWriteExt;
        let (client, server) = tokio::io::duplex(64 * 1024);
        let h = tokio::spawn(handle_connection(
            server,
            axum::Router::new(),
            Duration::from_secs(20),
            watch::channel(false).1,
        ));
        let (mut rd, mut wr) = tokio::io::split(client);
        wr.write_all(&[mllp::SB]).await.unwrap();
        let block = vec![b'X'; mllp::MAX_FRAME_BYTES];
        // The message up to its limit, and then as much again as is dropped.
        for n in 0..9 {
            wr.write_all(&block)
                .await
                .unwrap_or_else(|e| panic!("closed after {n} MiB: {e}"));
        }
        // No more than that: this is not a place to send bytes to for ever.
        assert!(wr.write_all(&block).await.is_err());
        h.await.unwrap().unwrap();
        let ack = mllp::read_frame(&mut rd).await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&ack).contains("message too large"));
    }

    #[tokio::test]
    async fn the_answer_to_a_batch_or_a_file_of_batches_is_passed_on() {
        for start in ["BHS|", "FHS|", "MSH|"] {
            let answer = format!("{start}^~\\&|PAS\r");
            let said = answer.clone();
            let router = axum::Router::new().route(
                "/api/hl7/v2/batch",
                axum::routing::post(|| async move { said }),
            );
            let batch = b"BHS|^~\\&|EMR|WARDS|PAS|HOSP\rBTS|0\r";
            assert_eq!(dispatch_frame(&router, batch).await, answer);
        }
    }

    #[test]
    fn the_settings_are_read_from_the_environment() {
        let _lock = crate::config::TEST_ENV_LOCK.blocking_lock();
        // SAFETY: the lock is held, so no other test reads or writes the environment.
        let put = |k: &str, v: Option<&str>| unsafe {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        };
        put("PAS_HL7_IDLE_SECONDS", Some("7"));
        put("PAS_HL7_MAX_CONNECTIONS", Some("3"));
        let read = MllpOptions::from_env();
        put("PAS_HL7_IDLE_SECONDS", None);
        put("PAS_HL7_MAX_CONNECTIONS", None);
        let read = read.unwrap();
        assert_eq!(
            (read.idle, read.max_connections),
            (Duration::from_secs(7), 3)
        );
    }

    #[tokio::test]
    async fn handle_connection_exercises_normal_not_mllp_idle_and_oversize_over_duplex() {
        let ok_router = axum::Router::new().route(
            "/api/hl7/v2/admit",
            axum::routing::post(|| async {
                "MSH|^~\\&|PAS|HOSP|SEND|FAC|20261130120001||ACK^A01|A1|P|2.5\rMSA|AA|M1"
            }),
        );

        // 1. Happy frame + clean close.
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let h = tokio::spawn(handle_connection(
            server,
            ok_router.clone(),
            Duration::from_secs(2),
            watch::channel(false).1,
        ));
        let msg = b"MSH|^~\\&|SEND|FAC|PAS|HOSP|20261130120000||ADT^A01|M1|P|2.5\rPID|1||12345";
        mllp::write_frame(&mut client, msg).await.unwrap();
        let reply = mllp::read_frame(&mut client).await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&reply).contains("MSA|AA|M1"));
        drop(client);
        h.await.unwrap().unwrap();

        // 2. Non-MLLP traffic closes cleanly.
        let (mut client, server) = tokio::io::duplex(4096);
        let h = tokio::spawn(handle_connection(
            server,
            ok_router.clone(),
            Duration::from_secs(2),
            watch::channel(false).1,
        ));
        use tokio::io::AsyncWriteExt;
        client.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
        client.shutdown().await.unwrap();
        h.await.unwrap().unwrap();

        // 3. Idle timeout closes cleanly.
        let (_client, server) = tokio::io::duplex(4096);
        handle_connection(
            server,
            ok_router.clone(),
            Duration::from_millis(15),
            watch::channel(false).1,
        )
        .await
        .unwrap();

        // 4. Oversize frame returns an AE ACK and drains gently.
        let (mut client, server) = tokio::io::duplex(128 * 1024);
        let h = tokio::spawn(handle_connection(
            server,
            ok_router.clone(),
            Duration::from_secs(2),
            watch::channel(false).1,
        ));
        let writer = tokio::spawn(async move {
            let mut big = vec![mllp::SB];
            big.extend(std::iter::repeat_n(b'X', 1024 * 1024 + 2048));
            let _ = client.write_all(&big).await;
            let _ = client.shutdown().await;
            mllp::read_frame(&mut client).await
        });
        h.await.unwrap().unwrap();
        let ack = writer.await.unwrap().unwrap().unwrap();
        assert!(String::from_utf8_lossy(&ack).contains("MSA|AE|"));

        // 5. Invalid bind address sets STOPPED and returns Err.
        let err = MllpServer::new(ok_router)
            .serve("invalid:bind:address")
            .await;
        assert!(err.is_err());

        // 6. Malformed PEM certificate / client CA and MSH-less message routing.
        assert!(
            tls_server_config(
                b"-----BEGIN CERTIFICATE-----\n@@@\n-----END CERTIFICATE-----\n",
                b"",
                None
            )
            .is_err()
        );
        assert!(
            tls_server_config(
                b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
                b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
                Some(b"-----BEGIN CERTIFICATE-----\n@@@\n-----END CERTIFICATE-----\n")
            )
            .is_err()
        );
        assert!(
            tls_server_config(
                b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
                b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
                Some(b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n")
            )
            .is_err()
        );
        let no_msh = crate::hl7v2::Message {
            separators: er7::Separators::default(),
            segments: vec![],
        };
        assert_eq!(message_type(&no_msh), (String::new(), String::new()));
    }

    #[tokio::test]
    async fn a_peer_that_never_starts_its_tls_handshake_is_disconnected() {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(std::io::sink)
            .try_init();

        // 1. serve("127.0.0.1:0") binds and logs its address before entering accept loop.
        let srv = tokio::spawn(MllpServer::new(Router::new()).serve("127.0.0.1:0"));
        tokio::time::sleep(Duration::from_millis(30)).await;
        srv.abort();

        // 2. A silent TCP peer against a TLS MLLP listener triggers the TLS handshake timeout.
        let cert = std::fs::read(fixture_path("server.pem")).unwrap();
        let key = std::fs::read(fixture_path("server.key")).unwrap();
        let tls = tls_server_config(&cert, &key, None).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let opts = MllpOptions {
            tls: Some(Arc::new(tls)),
            idle: Duration::from_millis(40),
            max_connections: 4,
        };
        let tls_srv = tokio::spawn(
            MllpServer::new(Router::new())
                .with_options(opts)
                .serve_listener(listener),
        );
        // It says nothing, and the listener closes the connection, which gives its place to another (FND-227).
        let mut silent = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut byte = [0_u8; 1];
        let closed = tokio::io::AsyncReadExt::read(&mut silent, &mut byte);
        let read = tokio::time::timeout(Duration::from_secs(5), closed)
            .await
            .expect("still connected after the timeout");
        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
        tls_srv.abort();
    }
}
