//! The server program itself (FND-69): it starts, answers, and at SIGTERM ends by itself, which is what a rolling
//! deployment and `podman stop` ask of it. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::sql::{Conn, Param, Stmt};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};
use uuid::Uuid;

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

/// The server on a free port, with the jobs that are off unless asked for, once it answers. And its first answer.
fn start() -> (Server, u16, String) {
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
        .env("PAS_BACKFILL_OFFERS", "true")
        .env("PAS_LINK_BASE_URL", "https://pas.test")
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
    (server, port, health)
}

/// Ask it to stop, and wait until it has.
fn stop(server: &mut Server) {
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
}

#[test]
fn healthcheck_flag_probes_local_listener_without_a_database() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local listener");
    let port = listener.local_addr().expect("local addr").port();
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut req = [0_u8; 512];
            let _ = stream.read(&mut req);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"data\":{\"status\":\"ok\",\"database\":\"ok\"}}");
        }
    });
    let ok = common::bare_command(env!("CARGO_BIN_EXE_patient-administration-system"))
        .arg("--healthcheck")
        .arg("/api/health")
        .env("SERVER_PORT", port.to_string())
        .status()
        .expect("run --healthcheck");
    assert!(ok.success(), "expected --healthcheck to succeed");
    let _ = handle.join();
    let fail = common::bare_command(env!("CARGO_BIN_EXE_patient-administration-system"))
        .arg("--healthcheck")
        .arg("/api/health")
        .env("SERVER_PORT", port.to_string())
        .status()
        .expect("run --healthcheck against closed port");
    assert!(!fail.success(), "expected --healthcheck to fail");
}

#[test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
fn the_server_starts_answers_and_ends_by_itself_when_asked_to_stop() {
    let (mut server, port, health) = start();
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");
    stop(&mut server);
    assert!(
        get(port, "/api/health").is_none(),
        "nobody listens any more"
    );
}

/// Work that waited while no server ran, by what is to be true of it once it is done.
async fn work_that_waited(s: &AppState) -> Vec<(&'static str, Stmt)> {
    let (tag, sys) = (Uuid::new_v4().simple().to_string(), UserContext::system());
    let key = format!("{tag}{tag}");
    let (facility, ward, room, bed) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (call, offer) = (Uuid::new_v4(), Uuid::new_v4());
    let run = async |sql: &str, params: Vec<Param>| {
        s.db.run(Stmt::new(sql, params)).await.unwrap();
    };
    run(
        "INSERT INTO facilities (id, name, code, address, active, created_at, updated_at) \
         VALUES ($1,$2,$2,'{}'::jsonb,true,now(),now())",
        vec![facility.into(), format!("F{tag}").into()],
    )
    .await;
    run(
        "INSERT INTO wards (id, facility_id, name, code, capacity, active, created_at, updated_at) \
         VALUES ($1,$2,$3,$3,2,true,now(),now())",
        vec![ward.into(), facility.into(), format!("W{tag}").into()],
    )
    .await;
    run(
        "INSERT INTO rooms (id, ward_id, name, code, active, created_at, updated_at) VALUES ($1,$2,$3,$3,true,now(),now())",
        vec![room.into(), ward.into(), format!("R{tag}").into()],
    )
    .await;
    run(
        "INSERT INTO beds (id, room_id, name, code, created_at, updated_at) VALUES ($1,$2,$3,$3,now(),now())",
        vec![bed.into(), room.into(), format!("B{tag}").into()],
    )
    .await;
    s.adt
        .pre_admit_held(Uuid::new_v4(), bed, None, Some(30), &sys)
        .await
        .unwrap();
    run(
        "UPDATE bed_reservations SET created_at = now() - interval '2 hours', expires_at = now() - interval '1 hour' \
         WHERE bed_id = $1",
        vec![bed.into()],
    )
    .await;
    run(
        "INSERT INTO hl7_inbound_messages (sending_app, sending_facility, control_id_sha256, state, received_at) \
         VALUES ('T', 'T', $1, 'done', now() - interval '10 years')",
        vec![key.clone().into()],
    )
    .await;
    run(
        "INSERT INTO idempotency_keys (caller, key_sha256, request_sha256, state, created_at) \
         VALUES ('T', $1, $1, 'done', now() - interval '25 hours')",
        vec![key.clone().into()],
    )
    .await;
    run(
        "INSERT INTO staff_call_tasks (id, appointment_id, person_id, reason, due_at) \
         VALUES ($1, gen_random_uuid(), gen_random_uuid(), 'silent', now() + interval '1 hour')",
        vec![call.into()],
    )
    .await;
    run(
        "INSERT INTO slot_offers (id, release_id, slot_id, standby_entry_id, person_id, token_hash, offered_at, expires_at) \
         VALUES ($1, gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), $2, \
           now() - interval '2 hours', now() - interval '1 hour')",
        vec![offer.into(), key.clone().into()],
    )
    .await;
    let one = |sql: &str, id: Uuid| Stmt::new(sql, [id.into()]);
    let none = |sql: &str| Stmt::new(sql, [key.clone().into()]);
    vec![
        (
            "a lapsed hold gives its bed back",
            one(
                "SELECT count(*) AS n FROM beds WHERE id = $1 AND status = 'available'",
                bed,
            ),
        ),
        (
            "an old message's key is removed",
            none(
                "SELECT count(*) AS n FROM (SELECT 1) x WHERE NOT EXISTS (SELECT 1 FROM hl7_inbound_messages WHERE control_id_sha256 = $1)",
            ),
        ),
        (
            "an old request's key is removed",
            none(
                "SELECT count(*) AS n FROM (SELECT 1) x WHERE NOT EXISTS (SELECT 1 FROM idempotency_keys WHERE key_sha256 = $1)",
            ),
        ),
        (
            "a call to make is on the work queue",
            one(
                "SELECT count(*) AS n FROM work_items WHERE source_id = $1 AND status = 'open'",
                call,
            ),
        ),
        (
            "an offer nobody answered has run out",
            one(
                "SELECT count(*) AS n FROM slot_offers WHERE id = $1 AND status = 'expired'",
                offer,
            ),
        ),
    ]
}

/// Each job is tested by itself elsewhere; this is that the server runs them, without anyone asking.
#[test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
fn a_server_that_starts_does_the_work_that_waited_for_it() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let state = runtime.block_on(common::build_state(&common::database_url().unwrap()));
    let waited = runtime.block_on(work_that_waited(&state));
    for (what, done) in &waited {
        let n = runtime.block_on(state.db.count(done.clone())).unwrap();
        assert_eq!(n, 0, "{what}: it is still to do");
    }
    let (mut server, _, _) = start();
    for (what, done) in &waited {
        wait_for(what, 60, || {
            let n = runtime.block_on(state.db.count(done.clone())).unwrap();
            (n == 1).then_some(())
        });
    }
    stop(&mut server);
}

/// FND-156: a client that sends half a request and waits. The jobs were told to stop only once it had gone.
#[test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
fn a_request_half_sent_does_not_keep_the_server_from_stopping() {
    let (mut server, port, _) = start();
    let mut line = TcpStream::connect(("127.0.0.1", port)).unwrap();
    line.write_all(b"GET /api/hea").unwrap();
    let mut body = TcpStream::connect(("127.0.0.1", port)).unwrap();
    body.write_all(b"POST /api/appointments HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{")
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    stop(&mut server);
    drop((line, body));
}
