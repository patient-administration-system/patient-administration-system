//! Built-in HTTP health probe for shell-less container runtimes (`FROM scratch`, NFR-52).
//!
//! Invoked via `pas --healthcheck [path]` (default path `/api/health`) against
//! `127.0.0.1:${SERVER_PORT:-8080}` using only `std::net::TcpStream`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use crate::{Error, Result};

const DEFAULT_PATH: &str = "/api/health";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: usize = 4096;

/// Probe `127.0.0.1:${SERVER_PORT:-8080}` at `path` (default `/api/health`).
pub fn from_env_path(path: Option<&str>) -> Result<()> {
    let port = crate::config::env::count::<u16>("SERVER_PORT")?;
    let target = path.unwrap_or(DEFAULT_PATH);
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    probe_addr(addr, target, DEFAULT_TIMEOUT)
}

/// Perform an HTTP/1.0 GET to `addr` and succeed only on a `200` status line.
pub fn probe_addr(addr: SocketAddr, path: &str, timeout: Duration) -> Result<()> {
    if !path.starts_with('/') || path.contains(['\r', '\n', ' ']) {
        return Err(Error::config("healthcheck path must start with '/'"));
    }
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|_| Error::internal("healthcheck connection failed"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|_| Error::internal("healthcheck write failed"))?;
    let mut buf = [0_u8; MAX_RESPONSE_BYTES];
    let n = stream
        .read(&mut buf)
        .map_err(|_| Error::internal("healthcheck read failed"))?;
    let slice = buf.get(..n).unwrap_or(&[]);
    let text = String::from_utf8_lossy(slice);
    let status_line = text.lines().next().unwrap_or("");
    if is_http_200(status_line) {
        Ok(())
    } else {
        Err(Error::internal("healthcheck did not return HTTP 200"))
    }
}

fn is_http_200(status_line: &str) -> bool {
    status_line.starts_with("HTTP/1.1 200") || status_line.starts_with("HTTP/1.0 200")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve_once(response: &'static str) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0_u8; 512];
                let _ = stream.read(&mut req);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        addr
    }

    #[test]
    fn succeeds_on_http_200_and_fails_on_non_200_or_bad_path() {
        let ok = serve_once("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        assert!(probe_addr(ok, "/api/health", Duration::from_secs(2)).is_ok());

        let ok10 = serve_once("HTTP/1.0 200 OK\r\n\r\nok");
        assert!(probe_addr(ok10, "/api/health", Duration::from_secs(2)).is_ok());

        let fail = serve_once("HTTP/1.1 503 Service Unavailable\r\n\r\nno");
        assert!(probe_addr(fail, "/api/health", Duration::from_secs(2)).is_err());

        let bad = serve_once("NOT HTTP");
        assert!(probe_addr(bad, "/api/health", Duration::from_secs(2)).is_err());

        assert!(probe_addr(ok, "api/health", Duration::from_secs(1)).is_err());
        assert!(probe_addr(ok, "/a\r\nb", Duration::from_secs(1)).is_err());
    }

    #[test]
    fn from_env_path_reads_server_port_and_refuses_bad_port() {
        let addr = serve_once("HTTP/1.1 200 OK\r\n\r\nok");
        let port = addr.port().to_string();
        let _lock = crate::config::TEST_ENV_LOCK.blocking_lock();
        let old = std::env::var("SERVER_PORT").ok();
        // SAFETY: test holds TEST_ENV_LOCK and restores SERVER_PORT.
        unsafe { std::env::set_var("SERVER_PORT", &port) };
        let ok = from_env_path(None);
        unsafe { std::env::set_var("SERVER_PORT", "not-a-port") };
        let bad = from_env_path(Some("/api/health"));
        unsafe {
            match old {
                Some(v) => std::env::set_var("SERVER_PORT", v),
                None => std::env::remove_var("SERVER_PORT"),
            }
        }
        assert!(ok.is_ok(), "{ok:?}");
        assert!(bad.is_err());
    }

    #[test]
    fn connection_refused_returns_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        assert!(probe_addr(addr, "/api/health", Duration::from_secs(1)).is_err());
    }
}
