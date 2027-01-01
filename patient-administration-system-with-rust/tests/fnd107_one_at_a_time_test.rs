//! Small rules of booking that held only while nobody else was looking (audit 2026-12-22): locks taken in one order
//! (FND-62, FND-101), a one-to-one appointment that stays one (FND-102), one open account and one grant for each proxy
//! (FND-107), and interpreters that somebody has to cancel (FND-109). Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::group_sessions::GroupSessionService;
use patient_administration_system::interpreter::{InterpreterService, ToCancel};
use patient_administration_system::models::Iso4217;
use patient_administration_system::models::appointment::CancellationReason;
use patient_administration_system::proxy::{NewAuthority, ProxyService};
use patient_administration_system::writeback::{ReplyAction, ReplyRequest};
use patient_administration_system::{Error, Result};
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

async fn state() -> AppState {
    common::build_state(&common::database_url().unwrap()).await
}

/// One of the two was refused by a rule, not stopped by the database: `Error::Database` is what a deadlock would be.
fn no_deadlock<A, B>(round: usize, a: &Result<A>, b: &Result<B>) {
    for e in [a.as_ref().err(), b.as_ref().err()].into_iter().flatten() {
        assert!(!matches!(e, Error::Database(_)), "round {round}: {e:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn choosing_a_new_time_by_two_routes_at_once_moves_the_patient_once() {
    let s = state().await;
    for round in 0..25 {
        let schedule = common::new_schedule_for(&s.db, &format!("svc-{}", Uuid::new_v4()))
            .await
            .id;
        let person = Uuid::new_v4();
        let own = common::free_slot(&s.db, schedule, 4).await;
        let appt = s
            .scheduling
            .book_slot(own.id, person, &sys())
            .await
            .unwrap();
        let other = common::free_slot(&s.db, schedule, 8).await;
        let offer = s.rebooking.offer(appt.id).await.unwrap();
        let reply = ReplyRequest {
            message_id: format!("m-{}", Uuid::new_v4()),
            action: ReplyAction::Rebook,
            appointment_id: appt.id,
            person_id: person,
            channel: Some("sms".into()),
            barrier_code: None,
            new_slot_id: Some(other.id),
            modality: None,
            received_at: None,
        };
        let ctx = sys();
        let (a, b) = tokio::join!(
            s.rebooking
                .choose(appt.id, offer.offer_id.unwrap(), other.id, &ctx),
            s.writeback.apply(reply, &ctx),
        );
        no_deadlock(round, &a, &b);
        let live =
            "SELECT count(*) AS n FROM appointments WHERE person_id = $1 AND status = 'booked'";
        let live = s.db.count(Stmt::new(live, [person.into()])).await.unwrap();
        assert_eq!(live, 1, "round {round}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_proposed_slot_and_an_ordinary_booking_of_it_do_not_block_each_other() {
    let s = state().await;
    let schedule = common::new_schedule(&s.db).await.id;
    for round in 0..40 {
        let person = Uuid::new_v4();
        let days = 20 + i64::try_from(round).unwrap();
        let slot = common::free_slot(&s.db, schedule, days).await;
        let proposal = Uuid::new_v4();
        s.db.run(Stmt::new(
            "INSERT INTO slot_proposals (id, slot_id, person_id, status, expires_at) \
             VALUES ($1, $2, $3, 'proposed', now() + interval '1 hour')",
            [proposal.into(), slot.id.into(), person.into()],
        ))
        .await
        .unwrap();
        let (ctx, now) = (sys(), Timestamp::now());
        let booking = s.scheduling.book_slot(slot.id, person, &ctx);
        if round % 2 == 0 {
            let ttl = SignedDuration::from_mins(10);
            let hold = s.scheduling.hold_proposal(proposal, now, ttl, &ctx);
            let (a, b) = tokio::join!(hold, booking);
            no_deadlock(round, &a, &b);
            assert!(b.is_ok(), "round {round}: a hold of one's own is no bar");
        } else {
            let book = s.scheduling.book_proposal(proposal, None, now, &ctx);
            let (a, b) = tokio::join!(book, booking);
            no_deadlock(round, &a, &b);
            assert!(a.is_ok() != b.is_ok(), "round {round}: booked once");
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_booked_one_to_one_appointment_cannot_become_a_group_session() {
    let s = state().await;
    let groups = GroupSessionService::new(s.db.clone());
    let schedule = common::new_schedule(&s.db).await.id;
    let slot = common::free_slot(&s.db, schedule, 12).await.id;
    let person = Uuid::new_v4();
    let a = s.scheduling.book_slot(slot, person, &sys()).await.unwrap();
    let refused = groups.set_capacity(slot, 10, "Coordinator", &sys()).await;
    assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
    assert_eq!(groups.session(slot).await.unwrap().capacity, 1);

    // Nobody is booked any more, so it can. A group that has started to fill can still grow.
    let reason = CancellationReason::PatientRequest;
    s.scheduling.cancel(a.id, reason, &sys()).await.unwrap();
    let grow = async |n| groups.set_capacity(slot, n, "Coordinator", &sys()).await;
    grow(10).await.unwrap();
    s.scheduling.book_slot(slot, person, &sys()).await.unwrap();
    grow(12).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn two_requests_at_once_open_one_account() {
    let s = state().await;
    for round in 0..10 {
        let person = Uuid::new_v4();
        let open = || {
            let currency = Iso4217::new("EUR").unwrap();
            let billing = s.billing.clone();
            async move { billing.open_account(person, currency, &sys()).await }
        };
        let (a, b) = tokio::join!(tokio::spawn(open()), tokio::spawn(open()));
        let (a, b) = (a.unwrap(), b.unwrap());
        no_deadlock(round, &a, &b);
        assert!(a.is_ok() != b.is_ok(), "round {round}: one is refused");
        let sql = "SELECT count(*) AS n FROM accounts WHERE person_id = $1";
        let n = s.db.count(Stmt::new(sql, [person.into()])).await.unwrap();
        assert_eq!(n, 1, "round {round}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_proxy_has_one_grant_at_a_time() {
    let s = state().await;
    let svc = ProxyService::new(s.db.clone());
    let (person, proxy, now) = (Uuid::new_v4(), Uuid::new_v4(), Timestamp::now());
    let scopes = ["receive".to_string()];
    let hours = SignedDuration::from_hours;
    let grant = async |by: Uuid, at: Timestamp| {
        let new = NewAuthority {
            proxy_person_id: by,
            relationship: "daughter",
            basis: "patient_consent",
            scopes: &scopes,
            recorded_by: "Reception",
            expires_at: at + hours(48),
        };
        svc.grant(person, &new, at, &sys()).await
    };
    let first = grant(proxy, now).await.unwrap();
    let second = grant(proxy, now).await;
    assert!(matches!(second, Err(Error::Conflict(_))), "{second:?}");
    grant(Uuid::new_v4(), now).await.expect("somebody else can");

    // Withdrawn, or run out: a new one can be recorded.
    svc.revoke(first.id, "Reception", now, &sys())
        .await
        .unwrap();
    grant(proxy, now).await.unwrap();
    grant(proxy, now + hours(49)).await.unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_interpreter_who_was_booked_is_listed_until_somebody_cancels_them() {
    let s = state().await;
    let svc = InterpreterService::new(s.db.clone());
    let schedule = common::new_schedule(&s.db).await.id;
    let person = Uuid::new_v4();
    let need = async |kind, language| {
        svc.set_need(person, kind, language, "Reception", &sys())
            .await
            .unwrap();
    };
    let listed = async || -> Vec<ToCancel> {
        common::every_page(|rows| svc.to_cancel(Timestamp::now(), rows))
            .await
            .into_iter()
            .filter(|c| c.person_id == person)
            .collect()
    };
    let confirm = async |appointment: Uuid, reference: &str| {
        let sql = "SELECT id::text AS v FROM interpreter_requests WHERE appointment_id = $1";
        let row =
            s.db.one(Stmt::new(sql, [appointment.into()]))
                .await
                .unwrap();
        let id: String =
            patient_administration_system::db::row::RowExt::col(&row.unwrap(), "v").unwrap();
        let now = Timestamp::now();
        svc.confirm(id.parse().unwrap(), "Desk", Some(reference), now, &sys())
            .await
            .unwrap();
    };
    need(Some("spoken"), Some("pl")).await;
    let mut appts = vec![];
    for days in [5, 6, 7] {
        let slot = common::free_slot(&s.db, schedule, days).await.id;
        appts.push(s.scheduling.book_slot(slot, person, &sys()).await.unwrap());
    }
    let reason = CancellationReason::PatientRequest;
    let cancel = async |id| s.scheduling.cancel(id, reason, &sys()).await.unwrap();

    // Never booked with the service: nothing to cancel.
    cancel(appts[0].id).await;
    assert!(listed().await.is_empty());

    // Booked, then the appointment is cancelled.
    confirm(appts[1].id, "INT-1").await;
    cancel(appts[1].id).await;
    let open = listed().await;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].booking_ref.as_deref(), Some("INT-1"));
    assert_eq!(open[0].booked_by, "Desk");
    let done = async |id, by| {
        svc.cancelled_with_service(id, by, Timestamp::now(), &sys())
            .await
    };
    assert!(done(open[0].id, "  ").await.is_err(), "a person is named");
    done(open[0].id, "Desk").await.unwrap();
    assert!(listed().await.is_empty());
    assert!(done(open[0].id, "Desk").await.is_err(), "once");
    assert_eq!(common::audit_count(&s.db, open[0].id, "done").await, 1);

    // Booked for Polish, and the patient needs Arabic: the Polish interpreter is the one to cancel.
    confirm(appts[2].id, "INT-2").await;
    need(Some("spoken"), Some("ar")).await;
    let open = listed().await;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].language.as_deref(), Some("pl"));

    // Booked for Arabic, and no interpreter is needed at all.
    confirm(appts[2].id, "INT-3").await;
    need(None, None).await;
    let refs: Vec<_> = listed()
        .await
        .into_iter()
        .filter_map(|c| c.booking_ref)
        .collect();
    assert_eq!(refs.len(), 2);
    assert!(refs.contains(&"INT-3".to_string()));
}

/// Somebody else's lock on a row of `table`, until the transaction ends.
async fn locked(
    s: &AppState,
    table: &str,
    id: Uuid,
) -> patient_administration_system::db::sql::Txn {
    use patient_administration_system::db::sql::Transact;
    let txn = s.db.begin_txn().await.unwrap();
    let sql = format!("SELECT id FROM {table} WHERE id = $1 FOR UPDATE");
    txn.run(Stmt::new(sql, [id.into()])).await.unwrap();
    txn
}

/// FND-171: an absence locks slots by id. A move that locked the later id first and waited for the earlier one, while
/// the absence held the earlier and waited for the later, was ended by the database.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_move_locks_its_slots_by_id_as_an_absence_does() {
    let s = state().await;
    let schedule = common::new_schedule(&s.db).await.id;
    let (a, b) = (
        common::free_slot(&s.db, schedule, 30).await,
        common::free_slot(&s.db, schedule, 40).await,
    );
    // The appointment is in the slot with the lower id, and moves to the one with the higher.
    let (low, high) = if a.id < b.id { (a, b) } else { (b, a) };
    let appt = s.scheduling.book_slot(low.id, Uuid::new_v4(), &sys()).await;
    let appt = appt.unwrap();
    let held = locked(&s, "slots", low.id).await;
    let moving = {
        let s = s.clone();
        tokio::spawn(async move { s.scheduling.rebook(appt.id, high.id, &sys()).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    let sql = "SELECT id FROM slots WHERE id = $1 FOR UPDATE NOWAIT";
    let free = s.db.run(Stmt::new(sql, [high.id.into()])).await;
    assert!(
        free.is_ok(),
        "it waits for the lower id holding nothing: {free:?}"
    );
    held.commit().await.unwrap();
    moving.await.unwrap().unwrap();
}

/// FND-172: a cancellation that read the entry before somebody removed it wrote it back as waiting.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_removal_from_the_waiting_list_survives_a_cancellation_at_the_same_moment() {
    use patient_administration_system::db::repositories::waitlist::WaitlistRepository;
    use patient_administration_system::models::waitlist::{
        Priority, WaitlistEntry, WaitlistStatus,
    };
    let s = state().await;
    let service = format!("svc-{}", Uuid::new_v4());
    let schedule = common::new_schedule_for(&s.db, &service).await.id;
    let entry = WaitlistEntry::new(Uuid::new_v4(), &service, Priority::Routine);
    let entry = WaitlistRepository::create_entry(&s.db, &entry)
        .await
        .unwrap();
    let slot = common::free_slot(&s.db, schedule, 9).await.id;
    let appt = s.scheduling.book_for_entry(entry.id, slot, &sys()).await;
    let appt = appt.unwrap();
    let held = locked(&s, "waitlist_entries", entry.id).await;
    let cancelling = {
        let s = s.clone();
        tokio::spawn(async move {
            let reason = CancellationReason::PatientRequest;
            s.scheduling.cancel(appt.id, reason, &sys()).await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    let sql = "UPDATE waitlist_entries SET status = 'removed', updated_at = now() WHERE id = $1";
    held.run(Stmt::new(sql, [entry.id.into()])).await.unwrap();
    held.commit().await.unwrap();
    cancelling.await.unwrap().unwrap();
    let now = WaitlistRepository::find_entry_by_id(&s.db, entry.id).await;
    assert_eq!(now.unwrap().unwrap().status, WaitlistStatus::Removed);
}
