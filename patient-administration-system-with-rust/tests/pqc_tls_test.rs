//! NFR-39: TLS key exchange in the server's own connections is the hybrid `X25519MLKEM768` when the peer
//! has it, a classical peer still connects, and what was negotiated is counted.

use std::sync::Arc;

use patient_administration_system::hl7v2::listener::{MllpOptions, MllpServer, tls_server_config};
use patient_administration_system::{metrics, tls};
use rustls::NamedGroup;
use rustls::crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::net::{TcpListener, TcpStream};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/tls/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn only(group: &'static dyn SupportedKxGroup) -> CryptoProvider {
    CryptoProvider {
        kx_groups: vec![group],
        ..tls::provider()
    }
}

fn client(provider: CryptoProvider) -> tokio_rustls::TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(&fixture("ca.pem")).unwrap())
        .unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(config))
}

async fn listener() -> std::net::SocketAddr {
    let config = tls_server_config(&fixture("server.pem"), &fixture("server.key"), None).unwrap();
    let options = MllpOptions {
        tls: Some(Arc::new(config)),
        ..MllpOptions::default()
    };
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let server = MllpServer::new(axum::Router::new()).with_options(options);
    tokio::spawn(server.serve_listener(socket));
    addr
}

async fn negotiated(addr: std::net::SocketAddr, provider: CryptoProvider) -> Option<NamedGroup> {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let stream = client(provider)
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .expect("handshake");
    stream
        .get_ref()
        .1
        .negotiated_key_exchange_group()
        .map(|g| g.name())
}

/// The listener counts after its side of the handshake, which may be a moment after the client's.
async fn counted(label: &str) -> bool {
    for _ in 0..200 {
        if metrics::mllp_tls_handshakes(label) > 0 {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn the_mllp_listener_negotiates_the_hybrid_and_still_takes_a_classical_sender() {
    let addr = listener().await;
    assert_eq!(
        negotiated(addr, tls::provider()).await,
        Some(NamedGroup::X25519MLKEM768)
    );
    assert!(counted("X25519MLKEM768").await);
    assert_eq!(
        negotiated(addr, only(aws_lc_rs::kx_group::X25519)).await,
        Some(NamedGroup::X25519)
    );
    assert!(counted("X25519").await);
}

/// The outbound half: a server that will take nothing but the hybrid completes the handshake with the HTTP
/// client the server code builds. A client without the hybrid could not.
#[tokio::test]
async fn an_outbound_http_client_offers_the_hybrid() {
    tls::ensure_provider();
    let certs = vec![CertificateDer::from_pem_slice(&fixture("server.pem")).unwrap()];
    let key = PrivateKeyDer::from_pem_slice(&fixture("server.key")).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(only(
        aws_lc_rs::kx_group::X25519MLKEM768,
    )))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (tcp, _) = socket.accept().await.unwrap();
        let stream = acceptor.accept(tcp).await.expect("handshake");
        stream
            .get_ref()
            .1
            .negotiated_key_exchange_group()
            .map(|g| g.name())
    });
    let ca = reqwest::Certificate::from_pem(&fixture("ca.pem")).unwrap();
    let http = reqwest::Client::builder()
        .tls_certs_only([ca])
        .build()
        .unwrap();
    // The server closes after the handshake, so the request itself fails; the handshake is what is tested.
    let _ = http.get(format!("https://localhost:{port}/")).send().await;
    assert_eq!(server.await.unwrap(), Some(NamedGroup::X25519MLKEM768));
}
