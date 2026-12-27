//! Built-in HTTP health probe for shell-less container runtimes (`FROM scratch`, NFR-52).
//!
//! Invoked via `pas --healthcheck [path]` (default path `/api/health`) against
//! `127.0.0.1:${SERVER_PORT:-8080}` using only `std::net::TcpStream`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use crate::{Error, Result};

const DEFAULT_PATH: &str = "/api/health";
const READ_PATH: &str =
    "/api/appointments?from=2026-01-01T00:00:00Z&to=2026-01-02T00:00:00Z&limit=1";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: u64 = 65536;

/// Probe `127.0.0.1:${SERVER_PORT:-8080}` at `path` (default `/api/health`).
pub fn from_env_path(path: Option<&str>) -> Result<()> {
    let port = crate::config::env::count::<u16>("SERVER_PORT")?;
    let target = path.unwrap_or(DEFAULT_PATH);
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    if target == "authenticated-read" {
        let token = crate::config::env::secret("API_TOKEN")?
            .ok_or_else(|| Error::config("authenticated probe requires API_TOKEN"))?;
        if token.contains(['\r', '\n']) {
            return Err(Error::config("invalid API_TOKEN"));
        }
        return probe(addr, READ_PATH, DEFAULT_TIMEOUT, Some(&token));
    }
    probe_addr(addr, target, DEFAULT_TIMEOUT)
}

/// Perform an HTTP/1.0 GET to `addr` and succeed only on a `200` status line.
pub fn probe_addr(addr: SocketAddr, path: &str, timeout: Duration) -> Result<()> {
    probe(addr, path, timeout, None)
}

fn probe(addr: SocketAddr, path: &str, timeout: Duration, token: Option<&str>) -> Result<()> {
    if !path.starts_with('/') || path.contains(['\r', '\n', ' ']) {
        return Err(Error::config("healthcheck path must start with '/'"));
    }
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|_| Error::internal("healthcheck connection failed"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let auth = match token {
        Some(v) => format!("Authorization: Bearer {v}\r\n"),
        None => String::new(),
    };
    let request =
        format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1\r\n{auth}Connection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|_| Error::internal("healthcheck write failed"))?;
    let mut bytes = Vec::new();
    stream
        .take(MAX_RESPONSE_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::internal("healthcheck read failed"))?;
    let text = String::from_utf8_lossy(&bytes);
    let (headers, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| Error::internal("incomplete healthcheck response"))?;
    let mut status = headers.split_whitespace();
    if !matches!(status.next(), Some("HTTP/1.1" | "HTTP/1.0")) || status.next() != Some("200") {
        return Err(Error::internal("healthcheck did not return HTTP 200"));
    }
    if path == DEFAULT_PATH || path == READ_PATH {
        let response: serde_json::Value =
            serde_json::from_str(body).map_err(|_| Error::internal("malformed probe response"))?;
        let data = response
            .get("data")
            .ok_or_else(|| Error::internal("missing probe data"))?;
        let ready = if path == DEFAULT_PATH {
            ["status", "database"]
                .iter()
                .all(|key| data.get(*key).and_then(serde_json::Value::as_str) == Some("ok"))
        } else {
            data.is_array()
        };
        if !ready {
            return Err(Error::internal("probe did not confirm readiness"));
        }
    }
    Ok(())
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
        let ok = serve_once(
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"data\":{\"status\":\"ok\",\"database\":\"ok\"}}",
        );
        assert!(probe_addr(ok, "/api/health", Duration::from_secs(2)).is_ok());

        let ok10 =
            serve_once("HTTP/1.0 200 OK\r\n\r\n{\"data\":{\"status\":\"ok\",\"database\":\"ok\"}}");
        assert!(probe_addr(ok10, "/api/health", Duration::from_secs(2)).is_ok());

        let fail = serve_once("HTTP/1.1 503 Service Unavailable\r\n\r\nno");
        assert!(probe_addr(fail, "/api/health", Duration::from_secs(2)).is_err());

        let degraded = serve_once(
            "HTTP/1.1 200 OK\r\n\r\n{\"data\":{\"status\":\"degraded\",\"database\":\"unreachable\"}}",
        );
        assert!(probe_addr(degraded, DEFAULT_PATH, DEFAULT_TIMEOUT).is_err());
        let denied = serve_once("HTTP/1.1 401 Unauthorized\r\n\r\n{}");
        assert!(probe(denied, READ_PATH, DEFAULT_TIMEOUT, Some("invalid")).is_err());
        let ready = serve_once("HTTP/1.1 200 OK\r\n\r\n{\"data\":[]}");
        assert!(probe(ready, READ_PATH, DEFAULT_TIMEOUT, Some("valid")).is_ok());
        let bad = serve_once("NOT HTTP");
        assert!(probe_addr(bad, "/api/health", Duration::from_secs(2)).is_err());

        assert!(probe_addr(ok, "api/health", Duration::from_secs(1)).is_err());
        assert!(probe_addr(ok, "/a\r\nb", Duration::from_secs(1)).is_err());
    }

    #[test]
    fn from_env_path_reads_server_port_and_refuses_bad_port() {
        let addr =
            serve_once("HTTP/1.1 200 OK\r\n\r\n{\"data\":{\"status\":\"ok\",\"database\":\"ok\"}}");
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
