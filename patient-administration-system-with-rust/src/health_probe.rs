//! Built-in HTTP health probe for shell-less container runtimes (`FROM scratch`, NFR-52).
//!
//! Invoked via `pas --healthcheck [what]` against `127.0.0.1:${SERVER_PORT:-8080}` using only
//! `std::net::TcpStream`. A restart cures only a process that hangs, so there is more than one question (NFR-54):
//!
//! - `live`: the process answers, whatever it says. For a liveness probe.
//! - `ready`, the default: the database is `ok`. For a readiness probe.
//! - `strict`: nothing at all is degraded. For a check after a deployment, never for a probe: every replica shares a
//!   neighbour that is down.
//! - `authenticated-read`: `API_TOKEN` reads one page of appointments.
//! - a path: it answers `200` (`/api/health` is `ready`).

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use crate::{Error, Result};

const DEFAULT_PATH: &str = "/api/health";
const READ_PATH: &str =
    "/api/appointments?from=2026-01-01T00:00:00Z&to=2026-01-02T00:00:00Z&limit=1";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: u64 = 65536;

/// What an answer must be for the probe to succeed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    /// Any HTTP answer.
    Answer,
    /// `200`.
    Ok,
    /// `200`, and health says the database is `ok`.
    Database,
    /// `200`, and health says that and that nothing else is degraded.
    Everything,
    /// `200`, and a list.
    List,
}

/// Probe `127.0.0.1:${SERVER_PORT:-8080}` for `what` (see the module; default `ready`).
pub fn from_env_path(what: Option<&str>) -> Result<()> {
    let port = crate::config::env::count::<u16>("SERVER_PORT")?;
    let target = what.unwrap_or("ready");
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    if target == "authenticated-read" {
        let token = crate::config::env::secret("API_TOKEN")?
            .ok_or_else(|| Error::config("authenticated probe requires API_TOKEN"))?;
        if token.contains(['\r', '\n']) {
            return Err(Error::config("invalid API_TOKEN"));
        }
        return probe(addr, READ_PATH, DEFAULT_TIMEOUT, Some(&token), Want::List);
    }
    probe_addr(addr, target, DEFAULT_TIMEOUT)
}

/// Ask the server at `addr` for `what` (see the module) with an HTTP/1.0 GET.
pub fn probe_addr(addr: SocketAddr, what: &str, timeout: Duration) -> Result<()> {
    let (path, want) = match what {
        // A path that is no route: answering it needs neither the database nor a neighbour.
        "live" => ("/", Want::Answer),
        "ready" | DEFAULT_PATH => (DEFAULT_PATH, Want::Database),
        "strict" => (DEFAULT_PATH, Want::Everything),
        path => (path, Want::Ok),
    };
    probe(addr, path, timeout, None, want)
}

fn probe(
    addr: SocketAddr,
    path: &str,
    timeout: Duration,
    token: Option<&str>,
    want: Want,
) -> Result<()> {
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
    if !matches!(status.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err(Error::internal("healthcheck answer is not HTTP"));
    }
    if want == Want::Answer {
        return Ok(());
    }
    if status.next() != Some("200") {
        return Err(Error::internal("healthcheck did not return HTTP 200"));
    }
    if want != Want::Ok {
        let response: serde_json::Value =
            serde_json::from_str(body).map_err(|_| Error::internal("malformed probe response"))?;
        let data = response
            .get("data")
            .ok_or_else(|| Error::internal("missing probe data"))?;
        let ok = |key: &str| data.get(key).and_then(serde_json::Value::as_str) == Some("ok");
        let ready = match want {
            Want::List => data.is_array(),
            Want::Everything => ok("status") && ok("database"),
            _ => ok("database"),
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
        let list = |addr, token| probe(addr, READ_PATH, DEFAULT_TIMEOUT, Some(token), Want::List);
        let denied = serve_once("HTTP/1.1 401 Unauthorized\r\n\r\n{}");
        assert!(list(denied, "invalid").is_err());
        let ready = serve_once("HTTP/1.1 200 OK\r\n\r\n{\"data\":[]}");
        assert!(list(ready, "valid").is_ok());
        let no_list = serve_once("HTTP/1.1 200 OK\r\n\r\n{\"data\":{}}");
        assert!(list(no_list, "valid").is_err());
        let bad = serve_once("NOT HTTP");
        assert!(probe_addr(bad, "/api/health", Duration::from_secs(2)).is_err());

        assert!(probe_addr(ok, "api/health", Duration::from_secs(1)).is_err());
        assert!(probe_addr(ok, "/a\r\nb", Duration::from_secs(1)).is_err());
    }

    /// FND-218: the probe that restarts a server failed when its neighbour was down, so every replica restarted at once.
    #[test]
    fn a_neighbour_that_is_down_fails_only_the_strict_probe() {
        const NEIGHBOUR: &str =
            "HTTP/1.1 200 OK\r\n\r\n{\"data\":{\"status\":\"degraded\",\"database\":\"ok\"}}";
        const DATABASE: &str = "HTTP/1.1 200 OK\r\n\r\n{\"data\":{\"status\":\"degraded\",\"database\":\"unreachable\"}}";
        const BUSY: &str = "HTTP/1.1 503 Service Unavailable\r\n\r\n";
        for (answer, live, ready, strict) in [
            (NEIGHBOUR, true, true, false),
            (DATABASE, true, false, false),
            (BUSY, true, false, false),
            ("NOT HTTP\r\n\r\n", false, false, false),
        ] {
            for (what, succeeds) in [("live", live), ("ready", ready), ("strict", strict)] {
                let done = probe_addr(serve_once(answer), what, Duration::from_secs(2));
                assert_eq!(done.is_ok(), succeeds, "{what}: {answer}");
            }
        }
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
