//! Shared test harness for integration tests.
//!
//! Tests that need PostgreSQL are `#[ignore]`d, so plain `cargo test` needs no database and
//! reports them as ignored. Run them with `DATABASE_URL=… cargo test -- --ignored`; if
//! `DATABASE_URL` is missing they fail loudly.

use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::connect;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::streaming::InMemoryEventPublisher;
use std::sync::Arc;

/// The database tests are `#[ignore]`d, so reaching this means someone asked for them
/// (`cargo test -- --ignored`). A missing database is then a failure, never a silent pass.
pub fn database_url() -> Option<String> {
    Some(
        std::env::var("DATABASE_URL").expect(
            "DATABASE_URL is required: these tests need PostgreSQL (see podman/compose.yml)",
        ),
    )
}

/// `DATABASE_URL` with another database's name, for a test that makes its own.
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub fn with_database(url: &str, name: &str) -> String {
    let (base, last) = url
        .rsplit_once('/')
        .expect("DATABASE_URL has a database name");
    let query = last.split_once('?').map(|(_, q)| format!("?{q}"));
    format!("{base}/{name}{}", query.unwrap_or_default())
}

/// A program with nothing in its environment but `PATH` and, when coverage is being measured, where to write what ran:
/// without that the run is not counted, and leaves a `default_*.profraw` in the source tree.
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub fn bare_command(program: &str) -> std::process::Command {
    let mut c = std::process::Command::new(program);
    c.env_clear();
    for name in ["PATH", "LLVM_PROFILE_FILE"] {
        if let Some(v) = std::env::var_os(name) {
            c.env(name, v);
        }
    }
    c
}

/// Turn logging on at every level, into nothing. The text of a log line and its values are worked out only when someone
/// listens, so without this no test runs that code: one that panics would be found by the first person to turn on
/// `debug`. A test that installs its own listener first keeps it.
fn write_every_log_line() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("patient_administration_system=trace,pas=trace")
        .with_writer(std::io::sink)
        .try_init();
}

#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub async fn build_state(url: &str) -> AppState {
    write_every_log_line();
    let db = connect(url).await.expect("connect");
    let publisher = Arc::new(InMemoryEventPublisher::new());
    AppState::new(db, publisher)
}

/// A fresh schedule, so a test's slots are its own.
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub async fn new_schedule(
    db: &patient_administration_system::db::sql::Pool,
) -> patient_administration_system::models::schedule::Schedule {
    use patient_administration_system::db::repositories::schedule::ScheduleRepository;
    use patient_administration_system::models::schedule::{Schedule, ScheduleOwner};
    let s = Schedule::new(
        ScheduleOwner::Practitioner(uuid::Uuid::new_v4()),
        "test-clinic".into(),
    );
    ScheduleRepository::create(db, &s)
        .await
        .expect("create schedule")
}

/// A free slot starting `in_days` days from now and lasting 30 minutes.
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub async fn free_slot(
    db: &patient_administration_system::db::sql::Pool,
    schedule_id: uuid::Uuid,
    in_days: i64,
) -> patient_administration_system::models::schedule::Slot {
    use patient_administration_system::db::repositories::slot::SlotRepository;
    use patient_administration_system::models::schedule::Slot;
    let start =
        jiff::Timestamp::now() + patient_administration_system::time::try_days(in_days).unwrap();
    let slot = Slot::new(
        schedule_id,
        start,
        start + jiff::SignedDuration::from_mins(30),
    );
    SlotRepository::create(db, &slot)
        .await
        .expect("create slot")
}

/// Is a person asked to ring about this appointment for this reason? Asked of the table: `open_calls` shows the
/// first 500 open tasks, so it loses a new one on a database that has seen many runs.
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub async fn call_is_open(
    db: &patient_administration_system::db::sql::Pool,
    appointment: uuid::Uuid,
    reason: &str,
) -> bool {
    db.count(Stmt::new(
        "SELECT count(*) AS n FROM staff_call_tasks WHERE appointment_id = $1 AND reason = $2 AND handled_at IS NULL",
        [appointment.into(), reason.to_string().into()],
    ))
    .await
    .unwrap()
        > 0
}

/// How many audit rows exist for an entity and action.
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub async fn audit_count(
    db: &patient_administration_system::db::sql::Pool,
    entity_id: uuid::Uuid,
    action: &str,
) -> i64 {
    let row = db
        .one(Stmt::new(
            "SELECT count(*) AS n FROM audit_log WHERE entity_id = $1 AND action = $2",
            [entity_id.into(), action.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    row.col("n").unwrap()
}

/// Like [`new_schedule`], for a named service, so a test's candidates are its own.
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub async fn new_schedule_for(
    db: &patient_administration_system::db::sql::Pool,
    service: &str,
) -> patient_administration_system::models::schedule::Schedule {
    use patient_administration_system::db::repositories::schedule::ScheduleRepository;
    use patient_administration_system::models::schedule::{Schedule, ScheduleOwner};
    let s = Schedule::new(
        ScheduleOwner::Practitioner(uuid::Uuid::new_v4()),
        service.into(),
    );
    ScheduleRepository::create(db, &s)
        .await
        .expect("create schedule")
}

/// A free slot starting `hours` hours from now (use for "cancelled a few hours before").
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub async fn free_slot_in_hours(
    db: &patient_administration_system::db::sql::Pool,
    schedule_id: uuid::Uuid,
    hours: i64,
) -> patient_administration_system::models::schedule::Slot {
    use patient_administration_system::db::repositories::slot::SlotRepository;
    use patient_administration_system::models::schedule::Slot;
    let start = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(hours);
    let slot = Slot::new(
        schedule_id,
        start,
        start + jiff::SignedDuration::from_mins(30),
    );
    SlotRepository::create(db, &slot)
        .await
        .expect("create slot")
}

/// Every row of a service's list, read 500 at a time, so that a test finds its own row however many earlier
/// runs have left in a long-used database (QUAL-50).
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub async fn every_page<T, F, Fut>(mut read: F) -> Vec<T>
where
    F: FnMut(patient_administration_system::paging::Rows) -> Fut,
    Fut: std::future::Future<Output = patient_administration_system::Result<Vec<T>>>,
{
    const PAGE: i64 = 500;
    let mut out = Vec::new();
    let mut offset = 0;
    loop {
        let page = read(patient_administration_system::paging::Rows::window(
            PAGE, offset,
        ))
        .await
        .unwrap();
        let n = page.len();
        out.extend(page);
        if i64::try_from(n).unwrap() < PAGE {
            return out;
        }
        offset += PAGE;
        assert!(offset < 1_000_000, "the list never ends");
    }
}

/// Every row of an API list, following `meta.next` from `first`, as one envelope `{"success": true, "data": [...]}`; or the first
/// answer that is not a `200`, as it came (QUAL-50).
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub async fn every_api_page<F, Fut>(
    mut get: F,
    first: &str,
) -> (axum::http::StatusCode, serde_json::Value)
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = (axum::http::StatusCode, serde_json::Value)>,
{
    let mut rows = Vec::new();
    let mut uri = first.to_string();
    for _ in 0..10_000 {
        let (status, v) = get(uri.clone()).await;
        if status != axum::http::StatusCode::OK {
            return (status, v);
        }
        rows.extend(v["data"].as_array().cloned().unwrap_or_default());
        match v["meta"]["next"].as_str() {
            Some(next) => uri = next.to_string(),
            None => return (status, serde_json::json!({ "success": true, "data": rows })),
        }
    }
    panic!("the list never ends: {first}");
}

/// Puts an environment variable back as it was when dropped. The integration tests are one binary, and libtest
/// runs them in one process, so a test that changes a variable must not leave it changed for the tests after it.
#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
pub struct RestoreEnv {
    name: &'static str,
    was: Option<std::ffi::OsString>,
}

#[allow(
    dead_code,
    reason = "each test file uses only some of the shared helpers"
)]
impl RestoreEnv {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            was: std::env::var_os(name),
        }
    }
}

impl Drop for RestoreEnv {
    fn drop(&mut self) {
        // SAFETY: the tests that change the environment run one at a time (`--test-threads=1` or a process each).
        unsafe {
            match &self.was {
                Some(v) => std::env::set_var(self.name, v),
                None => std::env::remove_var(self.name),
            }
        }
    }
}

/// `source` without the items marked `#[cfg(test)]`, for the tests that read the server's own code. Their lines are
/// left empty, so that line numbers hold, and what follows them is still read (FND-243). rustfmt writes the sources, so
/// an item that opens a block ends at the first closing brace with the indentation of its attribute.
pub fn production(source: &str) -> String {
    let mut out = Vec::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        if line.trim() != "#[cfg(test)]" {
            out.push(line);
            continue;
        }
        let closes = format!("{}}}", &line[..line.len() - line.trim_start().len()]);
        out.push("");
        let mut opened = false;
        for item in lines.by_ref() {
            out.push("");
            if opened && item.starts_with(&closes) || !opened && item.ends_with([';', '}']) {
                break;
            }
            opened |= item.ends_with('{');
        }
    }
    out.join("\n")
}

#[test]
fn only_the_marked_items_are_left_out() {
    let source = "a\n#[cfg(test)]\nuse x::{a, b};\nb\n    #[cfg(test)]\n    #[derive(Debug)]\n    fn t(\n        x: u8,\n    ) {\n        y(|| {\n        });\n    }\nc\n#[cfg(test)]\nmod tests {\n    fn u() {\n    }\n}\n#[cfg(test)]\nconst Z: S = S {};\nd";
    let read = production(source);
    assert_eq!(
        read.split_whitespace().collect::<Vec<_>>(),
        ["a", "b", "c", "d"]
    );
    assert_eq!(read.lines().count(), source.lines().count());
}
