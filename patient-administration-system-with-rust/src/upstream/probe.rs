//! What `GET /api/health` says about `person-service` and `worker-service`.
//!
//! The health route is open and exempt from the rate limit, so a call to it must not turn into a call to
//! the identity services: the answer is kept for [`PROBE_CACHE`], and callers that arrive during a probe
//! wait for it instead of starting their own. A service that hangs costs at most [`PROBE_TIMEOUT`].

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use super::{PersonClient, WorkerClient};
use crate::Result;

/// How long a health check waits for one upstream service.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long one answer is reused.
pub const PROBE_CACHE: Duration = Duration::from_secs(5);

/// What the last probe found for one service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamState {
    /// It answered with a success status.
    Ok,
    /// It did not answer in time, or answered with an error.
    Unreachable,
    /// Its URL is not set, so there was nothing to ask.
    NotConfigured,
}

impl UpstreamState {
    /// The value in the health response.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Unreachable => "unreachable",
            Self::NotConfigured => "not_configured",
        }
    }
}

/// Both services, as `GET /api/health` reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpstreamStatus {
    pub person_service: UpstreamState,
    pub worker_service: UpstreamState,
}

impl UpstreamStatus {
    /// True when a configured service is not answering. A service that is not configured does not count:
    /// a server with no upstream URLs is a normal way to run the bed and billing flows.
    pub fn is_degraded(self) -> bool {
        self.person_service == UpstreamState::Unreachable
            || self.worker_service == UpstreamState::Unreachable
    }
}

/// `PAS_REQUIRE_UPSTREAMS=true` refuses to start without both URLs. It checks only that they are set: a
/// service that is down is reported by `GET /api/health`, and must not stop a replica restarting.
pub fn missing_upstream_urls(person: Option<&str>, worker: Option<&str>) -> Option<String> {
    let missing: Vec<&str> = [
        ("PERSON_SERVICE_URL", person),
        ("WORKER_SERVICE_URL", worker),
    ]
    .into_iter()
    .filter(|(_, url)| url.is_none())
    .map(|(name, _)| name)
    .collect();
    (!missing.is_empty()).then(|| {
        format!(
            "PAS_REQUIRE_UPSTREAMS is set and these are missing: {}. Letters, patient search and HL7 ADT would fail",
            missing.join(" and ")
        )
    })
}

/// Keeps the last answer. One per server; see the module notes.
#[derive(Debug, Default)]
pub struct UpstreamProbe {
    last: Mutex<Option<(Instant, UpstreamStatus)>>,
}

impl UpstreamProbe {
    /// The state of both services, from the last answer if it is recent enough.
    pub async fn check(
        &self,
        person: Option<&Arc<dyn PersonClient>>,
        worker: Option<&Arc<dyn WorkerClient>>,
    ) -> UpstreamStatus {
        let mut last = self.last.lock().await;
        if let Some((at, status)) = *last
            && at.elapsed() < PROBE_CACHE
        {
            return status;
        }
        let (person_service, worker_service) = tokio::join!(
            state_of("person-service", person.map(|client| client.ping())),
            state_of("worker-service", worker.map(|client| client.ping())),
        );
        let status = UpstreamStatus {
            person_service,
            worker_service,
        };
        *last = Some((Instant::now(), status));
        status
    }
}

async fn state_of(name: &str, ping: Option<impl Future<Output = Result<()>>>) -> UpstreamState {
    let Some(ping) = ping else {
        return UpstreamState::NotConfigured;
    };
    match tokio::time::timeout(PROBE_TIMEOUT, ping).await {
        Ok(Ok(())) => UpstreamState::Ok,
        Ok(Err(e)) => {
            tracing::warn!(service = name, error = %e, "upstream health check failed");
            UpstreamState::Unreachable
        }
        Err(_) => {
            tracing::warn!(service = name, "upstream health check timed out");
            UpstreamState::Unreachable
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::upstream::{HttpPersonClient, HttpWorkerClient};

    fn person(url: String) -> Arc<dyn PersonClient> {
        Arc::new(HttpPersonClient::new(url, Duration::from_secs(30), None).expect("client"))
    }

    fn worker(url: String) -> Arc<dyn WorkerClient> {
        Arc::new(HttpWorkerClient::new(url, Duration::from_secs(30), None).expect("client"))
    }

    /// A server that answers every request with `status_line` and counts them. `None` never answers. Its URL has a
    /// path of its own and only requests for that path count: a connection that sends nothing, or one from another
    /// test that was given this port a moment ago, is not a request from this one.
    async fn server(status_line: Option<&'static str>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let path = format!("/{}", uuid::Uuid::new_v4().simple());
        let url = format!("http://{}{path}", listener.local_addr().expect("address"));
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (counter, path) = (counter.clone(), path.clone());
                tokio::spawn(async move {
                    let mut request = [0u8; 2048];
                    let read = socket.read(&mut request).await.unwrap_or(0);
                    if String::from_utf8_lossy(&request[..read]).contains(&path) {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                    match status_line {
                        Some(line) => {
                            let response =
                                format!("{line}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                            let _ = socket.write_all(response.as_bytes()).await;
                        }
                        None => tokio::time::sleep(Duration::from_secs(60)).await,
                    }
                });
            }
        });
        (url, hits)
    }

    /// Nothing listens on port 1, and it is never given out as a free port, so no other test's server can be there.
    const CLOSED_PORT: &str = "http://127.0.0.1:1";

    #[test]
    fn required_upstreams_name_what_is_missing() {
        assert_eq!(missing_upstream_urls(Some("p"), Some("w")), None);
        let both = missing_upstream_urls(None, None).expect("refused");
        assert!(
            both.contains("PERSON_SERVICE_URL and WORKER_SERVICE_URL"),
            "{both}"
        );
        let one = missing_upstream_urls(Some("p"), None).expect("refused");
        assert!(
            one.contains("WORKER_SERVICE_URL") && !one.contains("PERSON_SERVICE_URL"),
            "{one}"
        );
    }

    #[tokio::test]
    async fn a_service_that_answers_is_ok() {
        let (person_url, _) = server(Some("HTTP/1.1 200 OK")).await;
        let (worker_url, _) = server(Some("HTTP/1.1 200 OK")).await;
        let status = UpstreamProbe::default()
            .check(Some(&person(person_url)), Some(&worker(worker_url)))
            .await;
        assert_eq!(status.person_service, UpstreamState::Ok);
        assert_eq!(status.worker_service, UpstreamState::Ok);
        assert!(!status.is_degraded());
    }

    #[tokio::test]
    async fn a_closed_port_is_unreachable_and_degrades() {
        let status = UpstreamProbe::default()
            .check(Some(&person(CLOSED_PORT.into())), None)
            .await;
        assert_eq!(status.person_service, UpstreamState::Unreachable);
        assert!(status.is_degraded());
    }

    #[tokio::test]
    async fn an_error_status_is_unreachable() {
        let (url, _) = server(Some("HTTP/1.1 500 Internal Server Error")).await;
        let status = UpstreamProbe::default()
            .check(None, Some(&worker(url)))
            .await;
        assert_eq!(status.worker_service, UpstreamState::Unreachable);
        assert!(status.is_degraded());
    }

    #[tokio::test]
    async fn a_service_that_hangs_costs_no_more_than_the_timeout() {
        let (url, hits) = server(None).await;
        let started = Instant::now();
        let status = UpstreamProbe::default()
            .check(Some(&person(url)), None)
            .await;
        assert_eq!(status.person_service, UpstreamState::Unreachable);
        assert!(started.elapsed() < PROBE_TIMEOUT + Duration::from_secs(1));
        assert_eq!(hits.load(Ordering::SeqCst), 1, "the request did reach it");
    }

    #[tokio::test]
    async fn a_service_with_no_url_is_not_a_fault() {
        let status = UpstreamProbe::default().check(None, None).await;
        assert_eq!(status.person_service, UpstreamState::NotConfigured);
        assert_eq!(status.worker_service, UpstreamState::NotConfigured);
        assert!(!status.is_degraded());
    }

    #[tokio::test]
    async fn repeated_checks_reach_the_service_once() {
        let (url, hits) = server(Some("HTTP/1.1 200 OK")).await;
        let client = person(url);
        let probe = Arc::new(UpstreamProbe::default());
        let checks: Vec<_> = (0..20)
            .map(|_| {
                let (probe, client) = (probe.clone(), client.clone());
                tokio::spawn(async move { probe.check(Some(&client), None).await })
            })
            .collect();
        for check in checks {
            check.await.expect("check");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
