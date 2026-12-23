//! FND-69: two people change one record at the same moment. Each test holds the row until both requests wait for it, so
//! both have read it as it was, and the slower one is refused every time and not only when the timing is unlucky.
//! Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::backfill::BackfillService;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Param, Pool, Stmt, Transact};
use patient_administration_system::list_validation::NewCampaign;
use patient_administration_system::models::appointment::CancellationReason;
use patient_administration_system::models::waitlist::Priority;
use patient_administration_system::reply_links::{self, LinkAction};
use patient_administration_system::standby::StandbyInput;
use patient_administration_system::work_queue::{PhoneOutcome, WorkQueueService};
use patient_administration_system::writeback::{ReplyAction, ReplyRequest};
use patient_administration_system::{Error, Result};
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

async fn state() -> AppState {
    common::build_state(&common::database_url().unwrap()).await
}

/// The answers of `a` and `b`, which both waited for what `lock` holds.
async fn together<A, B>(
    db: &Pool,
    lock: Stmt,
    a: impl Future<Output = A>,
    b: impl Future<Output = B>,
) -> (A, B) {
    let held = db.begin_txn().await.unwrap();
    held.one(lock).await.unwrap().expect("something to hold");
    let me = held.one(Stmt::text("SELECT pg_backend_pid() AS pid".to_string()));
    let me: i32 = me.await.unwrap().unwrap().col("pid").unwrap();
    let let_go = async {
        // Who waits for this transaction, or for one that does.
        let waiting = format!(
            "WITH RECURSIVE w(pid) AS (SELECT {me} UNION SELECT a.pid FROM pg_stat_activity a \
             JOIN w ON w.pid = ANY(pg_blocking_pids(a.pid))) SELECT count(*) - 1 AS n FROM w"
        );
        for _ in 0..500 {
            if db.count(Stmt::text(waiting.clone())).await.unwrap() == 2 {
                held.commit().await.unwrap();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the two never both waited");
    };
    let (a, b, ()) = tokio::join!(a, b, let_go);
    (a, b)
}

/// One was done and the other was refused as a conflict, which a person can act on.
fn one_of_two<T: std::fmt::Debug>(what: &str, (a, b): (Result<T>, Result<T>)) {
    let refused = match (a, b) {
        (Ok(_), Err(e)) | (Err(e), Ok(_)) => e,
        other => panic!("{what}: {other:?}"),
    };
    assert!(matches!(refused, Error::Conflict(_)), "{what}: {refused:?}");
}

fn row(table: &str, id: Uuid) -> Stmt {
    Stmt::new(
        format!("SELECT 1 AS hit FROM {table} WHERE id = $1 FOR UPDATE"),
        [id.into()],
    )
}

async fn how_many(db: &Pool, sql: &str, param: impl Into<Param>) -> u64 {
    db.count(Stmt::new(sql, [param.into()])).await.unwrap()
}

/// NEW-2: each step of a waiting-list check is taken once, whoever else has the same page open.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_step_of_a_waiting_list_check_is_taken_once() {
    let s = state().await;
    let (service, person) = (format!("val-{}", Uuid::new_v4()), Uuid::new_v4());
    s.waitlist
        .add(None, person, service.clone(), Priority::Routine, &sys())
        .await
        .unwrap();
    let pathway = s.rtt.start(person, service.clone(), &sys()).await.unwrap();
    for sql in [
        "UPDATE rtt_clock_events SET event_at = now() - interval '30 weeks' WHERE pathway_id = $1",
        "UPDATE rtt_pathways SET started_at = now() - interval '30 weeks' WHERE id = $1",
    ] {
        s.db.run(Stmt::new(sql, [pathway.id.into()])).await.unwrap();
    }
    let v = &s.list_validation;
    let new = NewCampaign {
        name: "at once".into(),
        started_by: "Ms V".into(),
        service_type: Some(service),
        min_weeks: Some(20),
        reply_in_days: 14,
        final_wait_days: 14,
        limit: 10,
    };
    let c = v.start(new, &sys()).await.unwrap().id;
    let item = v.items(c, None, None, 10).await.unwrap()[0].id;
    let (ctx, held) = (sys(), || row("validation_items", item));

    let asked = together(
        &s.db,
        held(),
        v.mark_asked(c, item, "Ms V", "sms", &ctx),
        v.mark_asked(c, item, "Mr R", "phone", &ctx),
    );
    one_of_two("asked", asked.await);
    let checks = "SELECT count(*) AS n FROM still_needed_checks WHERE pathway_id = $1";
    assert_eq!(how_many(&s.db, checks, pathway.id).await, 1);

    let past = "UPDATE validation_campaigns SET reply_by = current_date - 1 WHERE id = $1";
    s.db.run(Stmt::new(past, [c.into()])).await.unwrap();
    let letters = together(
        &s.db,
        held(),
        v.letter_sent(c, item, "Ms V", None, &ctx),
        v.letter_sent(c, item, "Mr R", None, &ctx),
    );
    one_of_two("letter", letters.await);

    let answers = together(
        &s.db,
        held(),
        v.record_answer(c, item, "still_needed", "Ms V", &ctx),
        v.record_answer(c, item, "no_longer_needed", "Mr R", &ctx),
    );
    one_of_two("answer", answers.await);
    assert_eq!(how_many(&s.db, checks, pathway.id).await, 1);
}

/// TSC-1, TSC-8: an item is taken by one person, and one telephone call is recorded for it.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_piece_of_work_is_taken_once_and_closed_once() {
    let s = state().await;
    let svc = WorkQueueService::new(s.db.clone());
    let (id, ctx) = (Uuid::new_v4(), sys());
    s.db.run(Stmt::new(
        "INSERT INTO work_items (id, kind, source_id, person_id, queue, priority, due_at) \
         VALUES ($1, 'unreached', $2, $3, 'communication', 2, now())",
        [id.into(), Uuid::new_v4().into(), Uuid::new_v4().into()],
    ))
    .await
    .unwrap();
    let held = || row("work_items", id);
    let claims = together(
        &s.db,
        held(),
        svc.claim(id, "Sam", &ctx),
        svc.claim(id, "Kim", &ctx),
    );
    one_of_two("claim", claims.await);
    let calls = together(
        &s.db,
        held(),
        svc.record_phone_outcome(id, PhoneOutcome::Reached, "Sam", &ctx),
        svc.record_phone_outcome(id, PhoneOutcome::NoAnswer, "Kim", &ctx),
    );
    one_of_two("call", calls.await);
}

/// CAP-5: a link in a message is used once, however many times it is tapped.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_link_tapped_twice_is_used_once() {
    let s = state().await;
    let (schedule, ctx) = (common::new_schedule(&s.db).await.id, sys());
    let person = Uuid::new_v4();
    let own = common::free_slot(&s.db, schedule, 5).await;
    let appt = s.scheduling.book_slot(own.id, person, &ctx).await.unwrap();
    let expires = Timestamp::now() + SignedDuration::from_hours(24);
    let tokens = "SELECT 1 AS hit FROM reply_tokens WHERE appointment_id = $1 FOR UPDATE";
    let held = |appt: Uuid| Stmt::new(tokens, [appt.into()]);

    let token = reply_links::mint(&s.db, appt.id, person, expires)
        .await
        .unwrap();
    let links = &s.reply_links;
    let taps = together(
        &s.db,
        held(appt.id),
        links.act(&token, LinkAction::Confirm, true, &ctx),
        links.act(&token, LinkAction::Confirm, true, &ctx),
    );
    one_of_two("confirm", taps.await);

    // The same for choosing another time.
    let other = common::free_slot(&s.db, schedule, 8).await;
    let gone = "DELETE FROM reply_tokens WHERE appointment_id = $1";
    s.db.run(Stmt::new(gone, [appt.id.into()])).await.unwrap();
    let token = reply_links::mint(&s.db, appt.id, person, expires)
        .await
        .unwrap();
    s.rebooking.offer(appt.id).await.unwrap();
    let choices = together(
        &s.db,
        held(appt.id),
        links.choose(&token, other.id, &ctx),
        links.choose(&token, other.id, &ctx),
    );
    one_of_two("choose", choices.await);
    let live = "SELECT count(*) AS n FROM appointments WHERE person_id = $1 AND status = 'booked'";
    assert_eq!(how_many(&s.db, live, person).await, 1);
}

/// PILOT-8: an offer of a freed slot is answered once.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_offer_is_answered_once() {
    let s = state().await;
    let ctx = sys();
    let service = format!("svc-{}", Uuid::new_v4());
    let schedule = common::new_schedule_for(&s.db, &service).await.id;
    let svc = BackfillService::new(s.db.clone(), s.standby.clone(), s.communication.clone());
    for accept in [true, false] {
        let waiting = StandbyInput {
            person_id: Uuid::new_v4(),
            service_type: service.clone(),
            short_notice_ok: true,
            language: None,
            needs_transport: false,
            phone_only: false,
        };
        s.standby.add(waiting, &ctx).await.unwrap();
        let days = if accept { 5 } else { 6 };
        let slot = common::free_slot(&s.db, schedule, days).await;
        let first = s
            .scheduling
            .book_slot(slot.id, Uuid::new_v4(), &ctx)
            .await
            .unwrap();
        let why = CancellationReason::PatientRequest;
        s.scheduling.cancel(first.id, why, &ctx).await.unwrap();
        let freed = "SELECT id FROM slot_releases WHERE slot_id = $1 AND status = 'open'";
        let freed = s.db.one(Stmt::new(freed, [slot.id.into()])).await.unwrap();
        let release: Uuid = freed.unwrap().col("id").unwrap();
        let (offer, token) = svc.offer_next(release).await.unwrap().unwrap();
        let held = row("slot_offers", offer.id);
        if accept {
            let taps = together(
                &s.db,
                held,
                svc.accept(&token, &ctx),
                svc.accept(&token, &ctx),
            );
            one_of_two("accept", taps.await);
        } else {
            let taps = together(
                &s.db,
                held,
                svc.decline(&token, &ctx),
                svc.decline(&token, &ctx),
            );
            one_of_two("decline", taps.await);
        }
    }
}

/// CAP-2: a reply that is delivered twice at once is done once, and both deliveries get its one answer.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_reply_delivered_twice_at_once_gets_one_answer() {
    let s = state().await;
    let schedule = common::new_schedule(&s.db).await.id;
    let (person, ctx) = (Uuid::new_v4(), sys());
    let slot = common::free_slot(&s.db, schedule, 5).await;
    let appt = s.scheduling.book_slot(slot.id, person, &ctx).await.unwrap();
    let reply = ReplyRequest {
        message_id: format!("m-{}", Uuid::new_v4()),
        action: ReplyAction::Cancel,
        appointment_id: appt.id,
        person_id: person,
        channel: Some("sms".into()),
        barrier_code: None,
        new_slot_id: None,
        modality: None,
        received_at: None,
    };
    let held = Stmt::new(
        "SELECT 1 AS hit FROM (SELECT pg_advisory_xact_lock(hashtextextended($1, 0))) l",
        [reply.message_id.clone().into()],
    );
    let (a, b) = together(
        &s.db,
        held,
        s.writeback.apply(reply.clone(), &ctx),
        s.writeback.apply(reply.clone(), &ctx),
    )
    .await;
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!((&a.status, &a.reject_reason), (&b.status, &b.reject_reason));
    assert!(a.duplicate != b.duplicate, "one did it: {a:?} {b:?}");
}
