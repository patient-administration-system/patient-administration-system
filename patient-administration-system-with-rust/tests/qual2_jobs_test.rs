//! QUAL-2: background jobs run one at a time across replicas, survive a panic and stop on request.
//! Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::jobs::{Jobs, Outcome, claim, run_exclusive, run_leased};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use uuid::Uuid;

async fn db() -> patient_administration_system::db::sql::Pool {
    common::build_state(&common::database_url().unwrap())
        .await
        .db
}

/// A job name no other test or process uses.
fn name() -> String {
    format!("qual2-{}", Uuid::new_v4())
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn two_replicas_cannot_run_the_same_job_at_once() {
    let db = db().await;
    let job = name();
    let runs = Arc::new(AtomicUsize::new(0));
    let slow = |runs: Arc<AtomicUsize>| {
        move || async move {
            runs.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(400)).await;
            Ok(())
        }
    };
    let (a, b) = tokio::join!(
        run_exclusive(&db, &job, slow(runs.clone())),
        run_exclusive(&db, &job, slow(runs.clone())),
    );
    let mut outcomes = [a, b];
    outcomes.sort_by_key(|o| format!("{o:?}"));
    assert_eq!(outcomes, [Outcome::Ran, Outcome::Skipped]);
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the work ran exactly once");

    // The lock goes with the transaction: the next tick runs.
    let again = run_exclusive(&db, &job, slow(runs.clone())).await;
    assert_eq!(again, Outcome::Ran);
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn different_jobs_do_not_block_each_other() {
    let db = db().await;
    let (one, two) = (name(), name());
    let (a, b) = tokio::join!(
        run_exclusive(&db, &one, || async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(())
        }),
        run_exclusive(&db, &two, || async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(())
        }),
    );
    assert_eq!((a, b), (Outcome::Ran, Outcome::Ran));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_panic_is_reported_and_the_next_tick_still_runs() {
    let db = db().await;
    let job = name();
    let first = run_exclusive(&db, &job, || async { panic!("boom") }).await;
    assert_eq!(first, Outcome::Panicked);
    let next = run_exclusive(&db, &job, || async { Ok(()) }).await;
    assert_eq!(next, Outcome::Ran, "the lock was released after the panic");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_panicking_job_keeps_ticking_and_stop_finishes_the_current_run() {
    let db = db().await;
    let ticks = Arc::new(AtomicUsize::new(0));
    let finished = Arc::new(AtomicUsize::new(0));
    let mut jobs = Jobs::new(db);
    let (t, f) = (ticks.clone(), finished.clone());
    jobs.spawn("qual2-loop", Duration::from_millis(50), move || {
        let (t, f) = (t.clone(), f.clone());
        async move {
            let n = t.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                panic!("first run fails");
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            f.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    });
    // Waited for, not timed: a busy machine can take longer than any fixed pause.
    tokio::time::timeout(Duration::from_secs(30), async {
        while ticks.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the loop outlived the panic");
    let started = ticks.load(Ordering::SeqCst);
    jobs.stop(Duration::from_secs(5)).await;
    // Every run that started finished (the first one panicked, so one fewer finished).
    assert_eq!(
        finished.load(Ordering::SeqCst) + 1,
        ticks.load(Ordering::SeqCst)
    );
    assert!(
        ticks.load(Ordering::SeqCst) <= started + 1,
        "no new runs after stop"
    );
}

/// PA-10: work that returns an error is `Failed`, not `Ran`, and a database that cannot be reached is
/// `Unavailable`, not `Skipped` (which means a peer holds the lock and ran it).
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_error_is_a_failure_and_no_connection_is_not_a_peer_running_it() {
    let db = db().await;
    let job = name();
    let failed = run_exclusive(&db, &job, || async {
        Err(patient_administration_system::Error::internal(
            "the work failed",
        ))
    })
    .await;
    assert_eq!(failed, Outcome::Failed);
    let next = run_exclusive(&db, &job, || async { Ok(()) }).await;
    assert_eq!(
        next,
        Outcome::Ran,
        "the lock was released after the failure"
    );

    let nowhere = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy("postgres://pas:pas@127.0.0.1:1/pas")
        .unwrap();
    let ran = Arc::new(AtomicUsize::new(0));
    let r = ran.clone();
    let outcome = run_exclusive(&nowhere, &job, move || async move {
        r.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
    .await;
    assert_eq!(outcome, Outcome::Unavailable);
    assert_eq!(ran.load(Ordering::SeqCst), 0, "the work did not run");
}

/// PA-09: with a pool of one connection a job still runs and its work can use the database, because the job's
/// lease is taken in one statement and no connection is held while the work runs.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_job_runs_and_writes_with_a_pool_of_one_connection() {
    use patient_administration_system::db::row::RowExt;
    use patient_administration_system::db::sql::{Conn, Stmt};
    let url = std::env::var("DATABASE_URL").unwrap();
    let one = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(3))
        .connect(&url)
        .await
        .unwrap();
    let job = name();
    let pool = one.clone();
    let marker = job.clone();
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        run_exclusive(&one, &job, move || async move {
            pool.run(Stmt::new(
                "INSERT INTO job_leases (name, holder, held_until) VALUES ($1, $2, now())",
                [format!("{marker}-wrote").into(), Uuid::new_v4().into()],
            ))
            .await?;
            Ok(())
        }),
    )
    .await
    .expect("the tick finished within the time limit");
    assert_eq!(outcome, Outcome::Ran);
    let wrote: i64 = one
        .one(Stmt::new(
            "SELECT count(*)::bigint AS n FROM job_leases WHERE name = $1",
            [format!("{job}-wrote").into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("n")
        .unwrap();
    assert_eq!(wrote, 1, "the work's write went through");
    // The next tick, on the same single connection, runs again.
    let again = run_exclusive(&one, &job, || async { Ok(()) }).await;
    assert_eq!(
        again,
        Outcome::Ran,
        "the lease was given back when the run ended"
    );
}

/// FND-20: the lease was never renewed, so a run longer than it could meet another replica's.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_run_longer_than_its_lease_keeps_it_and_one_that_lost_it_stops() {
    let db = db().await;
    let job = name();
    let lease = Duration::from_secs(2);
    let work = |ms| {
        move || async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok(())
        }
    };
    let (long, other) = tokio::join!(run_leased(&db, &job, None, lease, work(4_000)), async {
        tokio::time::sleep(Duration::from_millis(3_000)).await;
        run_leased(&db, &job, None, lease, work(0)).await
    });
    assert_eq!((long, other), (Outcome::Ran, Outcome::Skipped));

    let finished = Arc::new(AtomicUsize::new(0));
    let seen = finished.clone();
    let work = move || async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        seen.fetch_add(1, Ordering::SeqCst);
        Ok(())
    };
    let (lost, ()) = tokio::join!(run_leased(&db, &job, None, lease, work), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        db.run(Stmt::new(
            "UPDATE job_leases SET holder = $2 WHERE name = $1",
            [job.clone().into(), Uuid::new_v4().into()],
        ))
        .await
        .unwrap();
    });
    assert_eq!(
        lost,
        Outcome::Panicked,
        "cut off, and not counted as a success"
    );
    assert_eq!(finished.load(Ordering::SeqCst), 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_claim_is_held_by_one_until_it_is_given_back_or_runs_out() {
    let db = db().await;
    let what = name();
    let mine = claim(&db, what.clone()).await.unwrap().unwrap();
    assert!(claim(&db, what.clone()).await.unwrap().is_none());
    mine.release(&db).await;
    let _dead = claim(&db, what.clone()).await.unwrap().unwrap();
    db.run(Stmt::new(
        "UPDATE send_claims SET claimed_until = now() - interval '1 second' WHERE name = $1",
        [what.clone().into()],
    ))
    .await
    .unwrap();
    let next = claim(&db, what)
        .await
        .unwrap()
        .expect("a crash does not hold it for ever");
    next.release(&db).await;
}
