//! Background jobs (QUAL-2): one runner for every timer loop in `main`.
//!
//! - **One at a time across replicas.** Each run takes the job's lease in
//!   `job_leases` (one statement; no connection is held while it works); a
//!   replica that does not get it skips that tick. A run releases its lease
//!   when it ends, and a crashed process's lease lapses after [`LEASE`].
//! - **A panic does not end the job.** Each run is its own task; a panic is
//!   logged and the next tick runs.
//! - **A failure is not a success.** The work returns a `Result`; an error is
//!   logged and counted as `Failed`, a missing connection as `Unavailable`,
//!   and neither moves the job's last success (PA-10, see `metrics`).
//! - **Clean shutdown.** `Jobs::stop` tells every loop to finish the run it
//!   is in and stop, and waits for them for a grace period.

use crate::db::sql::{Conn, Pool, Stmt};
use std::future::Future;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

crate::string_enum! {
    /// How a run that held the lease ended, as `job_leases.last_outcome` stores it (QUAL-28).
    pub enum LastOutcome {
        Ran = "ran",
        Failed = "failed",
        Panicked = "panicked",
    }
}

/// What happened to one tick of a job. Only `Ran` is a success; `Skipped` is the normal answer on a
/// replica that did not get the lock; the other three are failures, counted apart so an operator can tell a
/// job that errs from one that cannot reach the database (audit PA-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// This process held the lock and the work succeeded.
    Ran,
    /// Another replica holds the lock: it runs the work this tick.
    Skipped,
    /// No connection, or the lock could not be asked for: nobody knows whether the work ran.
    Unavailable,
    /// The work ran and returned an error; the error was logged.
    Failed,
    /// The work panicked; the panic was logged.
    Panicked,
}

/// How long a run may hold its job before another replica may take it: a run that dies (a crash, a lost
/// network) blocks the job for no longer than this. A run that is still working renews its lease three times in that
/// time, and one that has lost its lease is stopped (NFR-19).
pub const LEASE: Duration = Duration::from_secs(15 * 60);

/// Run `work` only if no other process is running the job `name`.
///
/// The job is held by a lease row in `job_leases`, taken and released each in one statement, so no connection
/// is held while the work runs and the work can use the whole pool, a pool of one included (audit PA-09). A
/// lease is taken when there is none or the last one has lapsed.
pub async fn run_exclusive<F, Fut>(db: &Pool, name: &str, work: F) -> Outcome
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = crate::Result<()>> + Send + 'static,
{
    run_recorded(db, name, None, work).await
}

/// [`run_exclusive`], recording the run on the job's lease row (OEMR-5): when it finished, how it ended, when it
/// last succeeded, how many runs and failures, and `every`, how often it is meant to run. The error itself is only
/// logged, never stored, so no client can be shown it.
pub async fn run_recorded<F, Fut>(
    db: &Pool,
    name: &str,
    every: Option<Duration>,
    work: F,
) -> Outcome
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = crate::Result<()>> + Send + 'static,
{
    run_leased(db, name, every, LEASE, work).await
}

/// [`run_recorded`] with a lease of its own length, for tests.
pub async fn run_leased<F, Fut>(
    db: &Pool,
    name: &str,
    every: Option<Duration>,
    lease: Duration,
    work: F,
) -> Outcome
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = crate::Result<()>> + Send + 'static,
{
    let holder = uuid::Uuid::new_v4();
    let lease_secs = i64::try_from(lease.as_secs().max(1)).unwrap_or(i64::MAX);
    let taken = db
        .one(Stmt::new(
            "INSERT INTO job_leases (name, holder, held_until, taken_at) \
             VALUES ($1, $2, now() + make_interval(secs => $3), now()) \
             ON CONFLICT (name) DO UPDATE SET holder = EXCLUDED.holder, held_until = EXCLUDED.held_until, \
               taken_at = EXCLUDED.taken_at \
             WHERE job_leases.held_until < now() \
             RETURNING holder",
            [name.into(), holder.into(), lease_secs.into()],
        ))
        .await;
    match taken {
        Ok(Some(_)) => {}
        Ok(None) => {
            tracing::debug!(target: "pas::jobs", job = name, "job is running elsewhere; skipped");
            return Outcome::Skipped;
        }
        Err(e) => {
            tracing::warn!(target: "pas::jobs", job = name, "job not run, no lease: {e}");
            return Outcome::Unavailable;
        }
    }
    let mut run = tokio::spawn(work());
    let ended = tokio::select! {
        ended = &mut run => ended,
        () = lease_lost(db, name, holder, lease) => {
            // Another replica may be running the job now, so this run goes no further.
            run.abort();
            run.await
        }
    };
    let outcome = match ended {
        Ok(Ok(())) => Outcome::Ran,
        Ok(Err(e)) => {
            tracing::warn!(target: "pas::jobs", job = name, "job failed: {e}");
            Outcome::Failed
        }
        Err(e) => {
            tracing::error!(target: "pas::jobs", job = name, "job panicked or was cancelled: {e}");
            Outcome::Panicked
        }
    };
    let ended = match outcome {
        Outcome::Ran => LastOutcome::Ran,
        Outcome::Failed => LastOutcome::Failed,
        _ => LastOutcome::Panicked,
    }
    .as_str();
    let every_secs: Option<i32> = every.and_then(|d| i32::try_from(d.as_secs().max(1)).ok());
    // Give the job back at once, with what came of the run; if this fails the lease lapses on its own.
    if let Err(e) = db
        .run(Stmt::new(
            "UPDATE job_leases SET held_until = now(), last_finished_at = now(), last_outcome = $3, \
               runs = runs + 1, failures = failures + CASE WHEN $3 = 'ran' THEN 0 ELSE 1 END, \
               last_success_at = CASE WHEN $3 = 'ran' THEN now() ELSE last_success_at END, \
               every_seconds = coalesce($4, every_seconds) \
             WHERE name = $1 AND holder = $2",
            [name.into(), holder.into(), ended.into(), every_secs.into()],
        ))
        .await
    {
        tracing::warn!(target: "pas::jobs", job = name, "job lease not released (it lapses): {e}");
    }
    outcome
}

/// Renew the lease three times in its length. Returns only when the lease is no longer this run's: another run took it,
/// or it could not be renewed before it ran out.
async fn lease_lost(db: &Pool, name: &str, holder: uuid::Uuid, lease: Duration) {
    let lease_secs = i64::try_from(lease.as_secs().max(1)).unwrap_or(i64::MAX);
    // RCA-DECL-1: the divisor is not zero, so the third always exists.
    let third = lease.checked_div(3).unwrap_or(lease);
    let mut renewed = tokio::time::Instant::now();
    loop {
        tokio::time::sleep(third).await;
        let asked = tokio::time::Instant::now();
        let kept = db
            .run(Stmt::new(
                "UPDATE job_leases SET held_until = now() + make_interval(secs => $3) \
                 WHERE name = $1 AND holder = $2",
                [name.into(), holder.into(), lease_secs.into()],
            ))
            .await;
        match kept {
            Ok(r) if r.rows_affected() > 0 => renewed = asked,
            Ok(_) => {
                tracing::error!(target: "pas::jobs", job = name, "the job's lease was taken by another run; this one stops");
                return;
            }
            Err(e) => {
                tracing::warn!(target: "pas::jobs", job = name, "job lease not renewed: {e}");
                if renewed.elapsed() >= lease {
                    return;
                }
            }
        }
    }
}

/// The right to do one thing that must not be done twice, such as to message a patient about an appointment. Two runs
/// can meet there although each job has a lease: the reminders and the ladder are different jobs, and a run can go on for
/// a moment after its lease is lost.
pub struct Claim {
    name: String,
    holder: uuid::Uuid,
}

/// Claim `name` for as long as [`LEASE`], or `None` when someone else has it. Look again, after this, at whether the
/// thing is still to be done.
pub async fn claim(db: &Pool, name: String) -> crate::Result<Option<Claim>> {
    let holder = uuid::Uuid::new_v4();
    let secs = i64::try_from(LEASE.as_secs()).unwrap_or(i64::MAX);
    let taken = db
        .run(Stmt::new(
            "INSERT INTO send_claims (name, holder, claimed_until) VALUES ($1, $2, now() + make_interval(secs => $3)) \
             ON CONFLICT (name) DO UPDATE SET holder = EXCLUDED.holder, claimed_until = EXCLUDED.claimed_until \
             WHERE send_claims.claimed_until < now()",
            [name.clone().into(), holder.into(), secs.into()],
        ))
        .await?;
    Ok((taken.rows_affected() > 0).then_some(Claim { name, holder }))
}

impl Claim {
    /// Give it back. If that fails the claim runs out by itself.
    pub async fn release(self, db: &Pool) {
        if let Err(e) = db
            .run(Stmt::new(
                "DELETE FROM send_claims WHERE name = $1 AND holder = $2",
                [self.name.into(), self.holder.into()],
            ))
            .await
        {
            tracing::warn!(target: "pas::jobs", "a claim was not given back (it runs out): {e}");
        }
    }
}

/// The set of running background jobs.
pub struct Jobs {
    db: Pool,
    stop: watch::Sender<bool>,
    handles: Vec<(&'static str, JoinHandle<()>)>,
}

impl Jobs {
    pub fn new(db: Pool) -> Self {
        Self {
            db,
            stop: watch::channel(false).0,
            handles: Vec::new(),
        }
    }

    /// Run `work` every `every`, the first time at once, until [`Jobs::stop`].
    pub fn spawn<F, Fut>(&mut self, name: &'static str, every: Duration, work: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = crate::Result<()>> + Send + 'static,
    {
        let db = self.db.clone();
        let mut stop = self.stop.subscribe();
        crate::metrics::job_registered(name, every);
        let handle = tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            loop {
                // Stop wins when both are ready, so no run starts after `stop`.
                tokio::select! {
                    biased;
                    _ = stop.changed() => break,
                    _ = tick.tick() => {}
                }
                let outcome = run_recorded(&db, name, Some(every), &work).await;
                crate::metrics::job_finished(name, outcome);
            }
            tracing::info!(target: "pas::jobs", job = name, "job stopped");
        });
        self.handles.push((name, handle));
    }

    /// The jobs started here, by name.
    pub fn names(&self) -> Vec<&'static str> {
        self.handles.iter().map(|(name, _)| *name).collect()
    }

    /// Ask every job to stop after its current run and wait up to `grace` for them all together.
    pub async fn stop(self, grace: Duration) {
        let _ = self.stop.send(true);
        let asked = tokio::time::Instant::now();
        for (name, handle) in self.handles {
            // RCA-DECL-1: past the grace nothing is left; a job that has ended is still seen to have ended.
            let left = grace.checked_sub(asked.elapsed()).unwrap_or(Duration::ZERO);
            if tokio::time::timeout(left, handle).await.is_err() {
                tracing::warn!(target: "pas::jobs", job = name, "job did not stop within {grace:?}");
            }
        }
    }
}

/// A job's run record, as an administrator reads it (OEMR-5). It holds no error text.
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub struct JobStatus {
    pub name: String,
    /// How often it is meant to run, once a run has said so.
    pub every_seconds: Option<i32>,
    /// When the last run started.
    #[schema(value_type = String, format = DateTime)]
    pub last_started_at: jiff::Timestamp,
    #[schema(value_type = Option<String>, format = DateTime)]
    pub last_finished_at: Option<jiff::Timestamp>,
    /// `ran`, `failed` or `panicked`.
    pub last_outcome: Option<String>,
    #[schema(value_type = Option<String>, format = DateTime)]
    pub last_success_at: Option<jiff::Timestamp>,
    pub runs: i64,
    pub failures: i64,
    /// A run holds it now.
    pub running: bool,
    /// It has not succeeded for twice its interval (at least [`STALE_FLOOR`]).
    pub stale: bool,
}

/// The shortest time without a success that makes a job stale, so a job that runs every few seconds is not
/// called stale for one slow run.
pub const STALE_FLOOR: Duration = Duration::from_secs(60);

/// Every job's run record, by name.
pub async fn statuses<C: Conn>(db: &C) -> crate::Result<Vec<JobStatus>> {
    use crate::db::row::RowExt;
    let floor = i64::try_from(STALE_FLOOR.as_secs()).unwrap_or(60);
    db.all(Stmt::new(
        "SELECT name, every_seconds, taken_at, last_finished_at, last_outcome, last_success_at, runs, failures, \
           held_until > now() AS running, \
           (every_seconds IS NOT NULL AND coalesce(last_success_at, recorded_since) \
              < now() - make_interval(secs => greatest(every_seconds * 2, $1))) AS stale \
         FROM job_leases ORDER BY name",
        [floor.into()],
    ))
    .await?
    .iter()
    .map(|r| {
        Ok(JobStatus {
            name: r.col("name")?,
            every_seconds: r.col("every_seconds")?,
            last_started_at: r.col("taken_at")?,
            last_finished_at: r.col("last_finished_at")?,
            last_outcome: r.col("last_outcome")?,
            last_success_at: r.col("last_success_at")?,
            runs: r.col("runs")?,
            failures: r.col("failures")?,
            running: r.col("running")?,
            stale: r.col("stale")?,
        })
    })
    .collect()
}

/// Resolves on Ctrl-C or, on Unix, SIGTERM (what a container runtime sends).
pub async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = term => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SIGTERM, which a container runtime sends, starts an orderly stop instead of ending the process.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_terminate_signal_asks_for_a_stop() {
        let mut stop = std::pin::pin!(shutdown_signal());
        // The first poll installs the handler; before that the signal would end this test run.
        let early = tokio::time::timeout(Duration::from_millis(200), &mut stop).await;
        assert!(early.is_err(), "nobody asked yet");
        let me = std::process::id().to_string();
        let sent = std::process::Command::new("kill")
            .args(["-TERM", &me])
            .status()
            .expect("kill runs");
        assert!(sent.success());
        tokio::time::timeout(Duration::from_secs(5), stop)
            .await
            .expect("the signal is seen");
    }

    /// A run that cannot renew its lease stops when the lease runs out, because another may start then.
    #[tokio::test]
    async fn a_run_whose_lease_cannot_be_renewed_stops_when_the_lease_ends() {
        let db = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        db.close().await;
        let lease = Duration::from_millis(300);
        let began = tokio::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(10),
            lease_lost(&db, "fnd69", uuid::Uuid::new_v4(), lease),
        )
        .await
        .expect("it stops");
        assert!(began.elapsed() >= lease, "not at the first failure");
    }

    /// FND-67: the grace is for all jobs together, not for each in turn.
    #[tokio::test]
    async fn stopping_waits_once_for_all_the_jobs() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        let mut jobs = Jobs::new(pool);
        for name in ["slow-1", "slow-2", "slow-3"] {
            jobs.handles.push((
                name,
                tokio::spawn(tokio::time::sleep(Duration::from_secs(60))),
            ));
        }
        jobs.handles.push(("ended", tokio::spawn(async {})));
        let asked = std::time::Instant::now();
        jobs.stop(Duration::from_secs(1)).await;
        let took = asked.elapsed();
        assert!(
            took >= Duration::from_secs(1) && took < Duration::from_millis(1900),
            "{took:?}"
        );
    }

    #[tokio::test]
    async fn run_exclusive_is_unavailable_when_the_pool_is_closed() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let outcome = run_exclusive(&pool, "closed-test", || async { Ok(()) }).await;
        assert_eq!(outcome, Outcome::Unavailable);
    }
}
