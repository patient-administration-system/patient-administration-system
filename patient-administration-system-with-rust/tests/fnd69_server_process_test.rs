//! The server program itself (FND-69): it starts, answers, and at SIGTERM ends by itself, which is what a rolling
//! deployment and `podman stop` ask of it. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// The process, killed if the test ends before it does.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The answer to one GET, or `None` while nobody listens.
fn get(port: u16, path: &str) -> Option<String> {
    let mut to = TcpStream::connect(("127.0.0.1", port)).ok()?;
    to.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
    write!(
        to,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut answer = String::new();
    to.read_to_string(&mut answer).ok()?;
    Some(answer)
}

fn wait_for<T>(what: &str, seconds: u64, mut look: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(
            Instant::now() < until,
            "{what}: not within {seconds} seconds"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
fn the_server_starts_answers_and_ends_by_itself_when_asked_to_stop() {
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("a free port")
        .port();
    let child = common::bare_command(env!("CARGO_BIN_EXE_patient-administration-system"))
        .env("DATABASE_URL", common::database_url().unwrap())
        .env("APP_ENV", "test")
        .env("SERVER_HOST", "127.0.0.1")
        .env("SERVER_PORT", port.to_string())
        // The jobs that are off unless asked for start and stop with the rest.
        .env("PAS_NOSHOW_SCORE", "true")
        .env("PAS_TRANSPORT_PROVIDER", "demo")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("run the server");
    let mut server = Server(child);
    let health = wait_for("the server answers", 60, || {
        if let Some(ended) = server.0.try_wait().expect("the server's state") {
            panic!("the server ended at once: {ended}");
        }
        get(port, "/api/health")
    });
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");

    let pid = server.0.id().to_string();
    let asked = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .expect("kill");
    assert!(asked.success());
    // It lets a job that is mid-run finish, for at most 30 seconds.
    let ended = wait_for("the server ends", 40, || {
        server.0.try_wait().expect("the server's state")
    });
    assert!(ended.success(), "{ended}");
    assert!(
        get(port, "/api/health").is_none(),
        "nobody listens any more"
    );
}
