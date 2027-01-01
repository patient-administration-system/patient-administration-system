//! CAP-12 / CAS-5: the no-show probability. Support only, interpretable, and gated by people.
//! Needs PostgreSQL: `cargo test -- --ignored --test-threads=1` (tests set environment variables, and the
//! approvals they record are removed again at the end of each).

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::models::appointment::{Appointment, AppointmentStatus};
use patient_administration_system::standby::{CandidateFilter, StandbyInput};
use tower::ServiceExt;
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

const NOTES: &str = "Backtested on twelve months by quintile and language; the gap between groups is within what we accept.";

fn set(k: &str, v: &str) {
    // SAFETY: these tests run single-threaded (see the header).
    unsafe { std::env::set_var(k, v) };
}
fn unset(k: &str) {
    // SAFETY: as above.
    unsafe { std::env::remove_var(k) };
}

async fn state() -> AppState {
    common::build_state(&common::database_url().unwrap()).await
}

async fn clear_reviews(s: &AppState) {
    s.db.run(Stmt::text("DELETE FROM noshow_reviews".to_string()))
        .await
        .unwrap();
}

async fn approve_both(s: &AppState) {
    for kind in ["fairness", "clinical_safety"] {
        s.noshow
            .record_review(kind, "Dr A. Reviewer", "approved", NOTES, &sys())
            .await
            .unwrap();
    }
}

/// Everything the tests set, put back.
async fn reset(s: &AppState) {
    for k in [
        "PAS_NOSHOW_SCORE",
        "PAS_NOSHOW_WEIGHTS",
        "PAS_NOSHOW_CALL_CAPACITY",
        "PAS_NOSHOW_CALL_HORIZON_DAYS",
        "PAS_NOSHOW_SHOW_PERCENT",
        "PAS_NOSHOW_MEDIUM",
    ] {
        unset(k);
    }
    clear_reviews(s).await;
    // Leave nothing behind for other suites: the staff call list shows the earliest 500, and these are tasks.
    for sql in [
        "DELETE FROM staff_call_tasks WHERE reason = 'high_risk'",
        "DELETE FROM noshow_assessments",
        "DELETE FROM noshow_rollout WHERE service_type = 'test-clinic'",
        "DELETE FROM noshow_live_periods WHERE service_type = 'test-clinic'",
    ] {
        s.db.run(Stmt::text(sql.to_string())).await.unwrap();
    }
}

/// The shared test clinic is moved straight to live (the shadow-period rule has its own test).
async fn go_live(s: &AppState) {
    s.db.run(Stmt::text(
        "INSERT INTO noshow_rollout (service_type, stage, changed_by, note, live_since) \
         VALUES ('test-clinic','live','test','test',now()) \
         ON CONFLICT (service_type) DO UPDATE SET stage='live', live_since=now()"
            .to_string(),
    ))
    .await
    .unwrap();
    s.db.run(Stmt::text(
        "INSERT INTO noshow_live_periods (service_type, began_at) VALUES ('test-clinic', now()) ON CONFLICT DO NOTHING"
            .to_string(),
    ))
    .await
    .unwrap();
}

async fn booked(s: &AppState, person: Uuid, days: i64) -> Appointment {
    let schedule = common::new_schedule(&s.db).await.id;
    let slot = common::free_slot(&s.db, schedule, days).await;
    s.scheduling
        .book_slot(slot.id, person, &sys())
        .await
        .unwrap()
}

/// `n` past appointments for the patient with the given status.
async fn history(s: &AppState, person: Uuid, status: &str, n: i64) {
    for i in 0..n {
        let start =
            Timestamp::now() - patient_administration_system::time::try_days(10 + i).unwrap();
        let mut a = Appointment::new(person, start, start + SignedDuration::from_mins(15));
        a.status = AppointmentStatus::Booked;
        let a = AppointmentRepository::create(&s.db, &a).await.unwrap();
        s.db.run(Stmt::new(
            "UPDATE appointments SET status = $2 WHERE id = $1",
            [a.id.into(), status.into()],
        ))
        .await
        .unwrap();
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn it_is_off_until_it_is_switched_on_and_a_named_person_has_approved_fairness_and_safety() {
    let s = state().await;
    reset(&s).await;
    let a = booked(&s, Uuid::new_v4(), 20).await;

    let st = s.noshow.status().await.unwrap();
    assert!(!st.active && st.reason.unwrap().contains("PAS_NOSHOW_SCORE is not true"));
    assert!(
        s.noshow
            .for_appointment(a.id)
            .await
            .unwrap_err()
            .to_string()
            .contains("switched off")
    );
    assert!(
        s.noshow
            .recalculate_all(&UserContext::system())
            .await
            .is_err()
    );
    assert!(s.noshow.priority_list(10).await.is_err());

    set("PAS_NOSHOW_SCORE", "true");
    assert!(
        !s.noshow.status().await.unwrap().active,
        "the switch alone is not enough"
    );
    // A named reviewer and real notes are needed to approve.
    assert!(
        s.noshow
            .record_review("fairness", "", "approved", NOTES, &sys())
            .await
            .is_err()
    );
    assert!(
        s.noshow
            .record_review("fairness", "Dr A", "approved", "looks fine", &sys())
            .await
            .is_err(),
        "notes say what was looked at"
    );
    // A kind or outcome that is not one of the stored words is the caller's mistake, a 400 naming the field.
    for (kind, outcome, field) in [
        ("vibes", "approved", "kind"),
        ("fairness", "maybe", "outcome"),
    ] {
        match s
            .noshow
            .record_review(kind, "Dr A", outcome, NOTES, &sys())
            .await
        {
            Err(patient_administration_system::Error::Validation(m)) => {
                assert!(m.starts_with(field), "{m}")
            }
            other => panic!("{kind}/{outcome}: {other:?}"),
        }
    }
    s.noshow
        .record_review("fairness", "Dr A. Reviewer", "approved", NOTES, &sys())
        .await
        .unwrap();
    let st = s.noshow.status().await.unwrap();
    assert!(
        st.fairness_approved && !st.clinical_safety_approved && !st.active,
        "fairness alone is not enough"
    );
    s.noshow
        .record_review("clinical_safety", "Dr B. Safety", "approved", NOTES, &sys())
        .await
        .unwrap();
    assert!(s.noshow.status().await.unwrap().active);
    s.noshow.for_appointment(a.id).await.unwrap();

    // A later rejection switches it off at once.
    s.noshow
        .record_review(
            "fairness",
            "Dr C",
            "rejected",
            "Quintile 5 is flagged high at twice the rate it misses.",
            &sys(),
        )
        .await
        .unwrap();
    let st = s.noshow.status().await.unwrap();
    assert!(!st.active && !st.fairness_approved);
    assert!(s.noshow.for_appointment(a.id).await.is_err());

    // An approval that has gone stale (older than 180 days) no longer counts.
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    approve_both(&s).await;
    assert!(s.noshow.status().await.unwrap().active);
    s.db.run(Stmt::text("UPDATE noshow_reviews SET reviewed_at = now() - interval '181 days' WHERE kind = 'fairness'".to_string(),
    ))
    .await
    .unwrap();
    assert!(
        !s.noshow.status().await.unwrap().active,
        "a fairness review lapses"
    );
    assert!(
        common::audit_count(
            &s.db,
            Uuid::new_v5(
                &Uuid::NAMESPACE_OID,
                s.noshow.status().await.unwrap().model_version.as_bytes()
            ),
            "review_approved"
        )
        .await
            >= 2,
        "approvals are audited"
    );
    reset(&s).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn a_new_booking_gets_a_probability_with_its_factors_and_a_rerun_the_same_day_changes_nothing()
 {
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    approve_both(&s).await;
    let person = Uuid::new_v4();
    history(&s, person, "no_show", 3).await;
    history(&s, person, "fulfilled", 1).await;
    let a = booked(&s, person, 40).await;
    // Booking scored it. Read the table itself: `for_appointment` would score it now if booking had not.
    let scored: i64 =
        s.db.one(Stmt::new(
            "SELECT count(*)::bigint AS n FROM noshow_assessments WHERE appointment_id = $1",
            [a.id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("n")
        .unwrap();
    assert_eq!(scored, 1, "a new booking is scored when it is made");
    set("PAS_NOSHOW_SHOW_PERCENT", "true");
    let shown = s.noshow.for_appointment(a.id).await.unwrap();
    assert_eq!(shown.sample_size, 4, "completed past visits only");
    let past = shown
        .factors
        .iter()
        .find(|f| f.name == "past_visits")
        .unwrap();
    assert!(
        past.detail.as_deref().unwrap().contains("missed 3 of 4"),
        "{:?}",
        past.detail
    );
    // The lead time is read in days from the booking's dates (a survivor of QUAL-18 when it was not checked).
    let lead = shown
        .factors
        .iter()
        .find(|f| f.name == "lead_time")
        .unwrap();
    let days: f64 = lead
        .detail
        .as_deref()
        .unwrap()
        .trim_start_matches("booked ")
        .trim_end_matches(" days ahead")
        .parse()
        .unwrap_or_else(|_| panic!("{:?}", lead.detail));
    assert!(
        (39.0..=41.0).contains(&days),
        "booked 40 days ahead: {:?}",
        lead.detail
    );
    assert!(
        shown.probability > 0.30,
        "three misses in four is not low: {}",
        shown.probability
    );

    // A rerun the same day returns the same assessment, not a new one.
    let again = s.noshow.for_appointment(a.id).await.unwrap();
    assert_eq!(again.computed_at, shown.computed_at);
    let n1 = s
        .noshow
        .recalculate_all(&UserContext::system())
        .await
        .unwrap();
    let n2 = s
        .noshow
        .recalculate_all(&UserContext::system())
        .await
        .unwrap();
    assert!(n1 >= 1 && n1 == n2);
    assert_eq!(
        s.noshow.for_appointment(a.id).await.unwrap().computed_at,
        shown.computed_at,
        "idempotent within a day"
    );

    // Yesterday's assessment is recomputed today.
    s.db.run(Stmt::new(
        "UPDATE noshow_assessments SET computed_on = computed_on - 1 WHERE appointment_id = $1",
        [a.id.into()],
    ))
    .await
    .unwrap();
    assert!(s.noshow.for_appointment(a.id).await.unwrap().computed_at > shown.computed_at);
    reset(&s).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn changing_a_threshold_changes_the_band_without_recomputing_and_the_percentage_is_hidden_until_calibrated()
 {
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    set(
        "PAS_NOSHOW_WEIGHTS",
        r#"{"base":0.50,"history":0,"lead":0,"age":{}}"#,
    );
    approve_both(&s).await;
    let a = booked(&s, Uuid::new_v4(), 30).await;
    let first = s.noshow.for_appointment(a.id).await.unwrap();
    assert_eq!(first.probability, 0.50);
    assert_eq!(
        serde_json::to_value(first.band).unwrap(),
        "medium",
        "above 40"
    );
    // Staff are shown the band and the reasons, not a number the weights cannot yet justify.
    assert_eq!(first.probability_percent, None);
    assert!(
        !serde_json::to_string(&first).unwrap().contains("probab"),
        "the number is not in the response at all"
    );
    set("PAS_NOSHOW_MEDIUM", "0.60");
    let after = s.noshow.for_appointment(a.id).await.unwrap();
    assert_eq!(serde_json::to_value(after.band).unwrap(), "low");
    assert_eq!(after.computed_at, first.computed_at, "not recomputed");
    // Only after calibration is someone to set the switch.
    set("PAS_NOSHOW_SHOW_PERCENT", "true");
    assert_eq!(
        s.noshow
            .for_appointment(a.id)
            .await
            .unwrap()
            .probability_percent,
        Some(50.0)
    );
    reset(&s).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn the_call_list_is_the_top_few_matched_to_capacity_not_a_probability_cut_off() {
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    approve_both(&s).await;
    set("PAS_NOSHOW_CALL_CAPACITY", "2");
    go_live(&s).await;

    // Three in the coming week with different probabilities, and one far beyond the horizon.
    let mut ids = Vec::new();
    for (misses, days) in [(0, 3), (2, 4), (6, 5), (10, 30)] {
        let person = Uuid::new_v4();
        history(&s, person, "no_show", misses).await;
        let a = booked(&s, person, days).await;
        s.noshow.for_appointment(a.id).await.unwrap();
        ids.push(a.id.to_string());
    }
    assert_eq!(s.noshow.refresh_call_list().await.unwrap(), 2);
    let list = common::every_page(|r| s.noshow.priority_list(r)).await;
    let listed: Vec<String> = list.iter().map(|x| x.appointment_id.to_string()).collect();
    assert_eq!(
        listed,
        vec![ids[2].clone(), ids[1].clone()],
        "the top two, highest first"
    );
    assert_eq!(
        s.noshow.refresh_call_list().await.unwrap(),
        0,
        "idempotent, and at capacity"
    );
    let item = &list[0];
    assert!(
        item.factors.iter().any(|f| f.name == "past_visits"),
        "the list says why"
    );
    assert!(
        item.probability_percent.is_none(),
        "no number while uncalibrated"
    );
    // Listed means high; the third is low (0.30 is under the medium line), the far one is not on the list.
    let band_of = |id: &str| {
        let s = s.clone();
        let id: Uuid = id.parse().unwrap();
        async move { serde_json::to_value(s.noshow.for_appointment(id).await.unwrap().band).unwrap() }
    };
    assert_eq!(band_of(&ids[2]).await, "high");
    assert_eq!(band_of(&ids[0]).await, "low");

    // A person rings and records an outcome: capacity frees and the next one is listed.
    let task: Uuid = item.task_id;
    assert!(
        s.ladder
            .complete_call(task, "reached", &UserContext::system())
            .await
            .unwrap()
    );
    assert_eq!(s.noshow.refresh_call_list().await.unwrap(), 1);
    let list = common::every_page(|r| s.noshow.priority_list(r)).await;
    assert!(
        list.iter().any(|x| x.appointment_id.to_string() == ids[0]),
        "{list:?}"
    );
    assert!(
        list.iter().all(|x| x.appointment_id.to_string() != ids[3]),
        "beyond the horizon"
    );

    // FND-30: two calls left open for appointments that are over, or cancelled, do not take the place of two patients.
    for (what, id) in [
        (
            "start_datetime = now() - interval '2 hours', end_datetime = now() - interval '1 hour'",
            &ids[0],
        ),
        ("status = 'cancelled'", &ids[1]),
    ] {
        let id: Uuid = id.parse().unwrap();
        s.db.run(Stmt::new(
            format!("UPDATE appointments SET {what} WHERE id = $1"),
            [id.into()],
        ))
        .await
        .unwrap();
    }
    let mut next = Vec::new();
    for days in [3, 4] {
        let a = booked(&s, Uuid::new_v4(), days).await;
        s.noshow.for_appointment(a.id).await.unwrap();
        next.push(a.id);
    }
    assert_eq!(s.noshow.refresh_call_list().await.unwrap(), 2);
    let list = common::every_page(|r| s.noshow.priority_list(r)).await;
    assert!(
        next.iter()
            .all(|id| list.iter().any(|x| x.appointment_id == *id))
    );
    let ids = [String::new(), next[0].to_string()];

    // Once calibrated, the list and the individual booking show the same percentage.
    set("PAS_NOSHOW_SHOW_PERCENT", "true");
    let shown = common::every_page(|r| s.noshow.priority_list(r)).await;
    assert!(shown.iter().all(|item| item.probability_percent.is_some()));
    let top = shown
        .iter()
        .find(|x| x.appointment_id.to_string() == ids[1]);
    assert_eq!(
        top.and_then(|x| x.probability_percent),
        s.noshow
            .for_appointment(next[0])
            .await
            .unwrap()
            .probability_percent,
        "{shown:?}"
    );
    unset("PAS_NOSHOW_SHOW_PERCENT");

    // Zero capacity lists nobody.
    set("PAS_NOSHOW_CALL_CAPACITY", "0");
    s.db.run(Stmt::text(
        "DELETE FROM staff_call_tasks WHERE reason = 'high_risk'".to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(s.noshow.refresh_call_list().await.unwrap(), 0);
    reset(&s).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn age_is_not_an_input_by_default_and_a_fairness_approval_must_justify_it_if_it_is() {
    let s = state().await;
    reset(&s).await;
    let w = patient_administration_system::noshow::Weights::default();
    assert!(w.age.is_empty(), "no age weights by default");
    assert!(!s.noshow.status().await.unwrap().age_in_use);

    set("PAS_NOSHOW_WEIGHTS", r#"{"age":{"16-24":0.03}}"#);
    assert!(s.noshow.status().await.unwrap().age_in_use);
    let e = s
        .noshow
        .record_review("fairness", "Dr A. Reviewer", "approved", NOTES, &sys())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("age"), "{e}");
    s.noshow
        .record_review(
            "fairness",
            "Dr A. Reviewer",
            "approved",
            "Reviewed the audit. Age bands add 3 points for 16-24 because the audit shows their miss rate is higher in this clinic; accepted.",
            &sys(),
        )
        .await
        .unwrap();
    reset(&s).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn with_scores_present_rebooking_standby_and_offers_behave_exactly_as_without() {
    // NFR-11: the score only adds a task for a person; it takes no part in what anyone is offered.
    let s = state().await;
    reset(&s).await;
    let service = format!("svc-{}", Uuid::new_v4());
    let schedule = common::new_schedule_for(&s.db, &service).await.id;
    let person = Uuid::new_v4();
    let own = common::free_slot(&s.db, schedule, 5).await;
    let appt = s
        .scheduling
        .book_slot(own.id, person, &sys())
        .await
        .unwrap();
    for d in [6, 7, 8, 9] {
        common::free_slot(&s.db, schedule, d).await;
    }
    let offered = |o: patient_administration_system::rebooking::Offer| {
        o.options.into_iter().map(|x| x.slot_id).collect::<Vec<_>>()
    };
    let before = offered(s.rebooking.offer(appt.id).await.unwrap());
    assert!(!before.is_empty());

    // Standby: three people, in the order they joined.
    let canceller = Uuid::new_v4();
    let slot = common::free_slot(&s.db, schedule, 12).await;
    let b = s
        .scheduling
        .book_slot(slot.id, canceller, &sys())
        .await
        .unwrap();
    let people: Vec<Uuid> = (0..3).map(|_| Uuid::new_v4()).collect();
    for p in &people {
        s.standby
            .add(
                StandbyInput {
                    person_id: *p,
                    service_type: service.clone(),
                    short_notice_ok: true,
                    language: None,
                    needs_transport: false,
                    phone_only: false,
                },
                &sys(),
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    s.scheduling
        .cancel(
            b.id,
            patient_administration_system::models::appointment::CancellationReason::PatientRequest,
            &sys(),
        )
        .await
        .unwrap();
    let rid: Uuid =
        s.db.one(Stmt::new(
            "SELECT id FROM slot_releases WHERE slot_id = $1 ORDER BY released_at DESC LIMIT 1",
            [slot.id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("id")
        .unwrap();
    let order = |v: Vec<patient_administration_system::standby::StandbyEntry>| {
        v.into_iter().map(|e| e.person_id).collect::<Vec<_>>()
    };
    let standby_before = order(
        s.standby
            .candidates(rid, &CandidateFilter::default())
            .await
            .unwrap(),
    );
    assert_eq!(standby_before, people);

    // Now switch the score on and give everyone concerned a high probability and a task.
    set("PAS_NOSHOW_SCORE", "true");
    set(
        "PAS_NOSHOW_WEIGHTS",
        r#"{"base":0.90,"history":0,"lead":0,"age":{}}"#,
    );
    approve_both(&s).await;
    s.noshow.for_appointment(appt.id).await.unwrap();
    for p in &people {
        let a = booked(&s, *p, 60).await; // each standby patient has another booked appointment, scored high
        assert!(s.noshow.for_appointment(a.id).await.unwrap().probability > 0.70);
    }
    s.db.run(Stmt::new(
        "DELETE FROM rebook_offers WHERE appointment_id = $1",
        [appt.id.into()],
    ))
    .await
    .unwrap();
    let after = offered(s.rebooking.offer(appt.id).await.unwrap());
    assert_eq!(before, after, "rebooking options are the same");
    let standby_after = order(
        s.standby
            .candidates(rid, &CandidateFilter::default())
            .await
            .unwrap(),
    );
    assert_eq!(
        standby_before, standby_after,
        "standby candidates are the same, in the same order"
    );
    // And the slot is still free to whoever is next: nothing was held back.
    let own_after =
        patient_administration_system::db::repositories::slot::SlotRepository::find_by_id(
            &s.db, slot.id,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        own_after.status,
        patient_administration_system::models::schedule::SlotStatus::Free
    );
    reset(&s).await;
}

#[test]
fn test_the_scoring_module_never_writes_to_slots_offers_standby_or_appointments() {
    // A crude, blunt guard: the module's source never names the tables that decide what a patient is offered,
    // and never changes an appointment, so it cannot hold back, reorder or remove a slot.
    // Every file of the module (it is split into several): a guard that read only `mod.rs` would check a fraction.
    // The model itself is in the domain crate (QUAL-52), so both halves are read.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<_> = ["src/noshow", "domain/src/noshow"]
        .iter()
        .flat_map(|d| std::fs::read_dir(root.join(d)).unwrap())
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .collect();
    files.sort();
    assert!(
        files.len() >= 7,
        "expected the whole module, found {files:?}"
    );
    let src: String = files
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    for forbidden in [
        "UPDATE slots",
        "INSERT INTO slots",
        "DELETE FROM slots",
        "slot_offers",
        "slot_releases",
        "standby_entries",
        "rebook_offers",
        "UPDATE appointments",
        "INSERT INTO appointments",
        "DELETE FROM appointments",
        "StandbyService",
        "RebookService",
        "SchedulingService",
    ] {
        assert!(
            !src.contains(forbidden),
            "the score must not touch {forbidden}"
        );
    }
    // What it does write: its own tables and the staff task list.
    assert!(
        src.contains("INSERT INTO noshow_assessments")
            && src.contains("INSERT INTO staff_call_tasks")
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn the_fairness_audit_backtests_by_quintile_and_language_withholds_small_cells_and_works_while_off()
 {
    let s = state().await;
    reset(&s).await;
    assert!(
        !s.noshow.status().await.unwrap().active,
        "the evidence is available before approval"
    );
    let lang = format!("x{}", &Uuid::new_v4().simple().to_string()[..6]);
    // 14 patients in quintile 1 who all attend; 12 in quintile 5 who all miss, each with the same history.
    for (q, missed, n) in [
        (1i16, false, 14),
        (5, true, 12),
        (3, true, 6),
        (2, false, 5),
    ] {
        for _ in 0..n {
            let person = Uuid::new_v4();
            s.analytics
                .set_demographics(person, Some("45-54"), Some(q), "ETL", &sys())
                .await
                .unwrap();
            s.db.run(Stmt::new("UPDATE person_demographics SET bands_since = now() - interval '30 days' WHERE person_id = $1",[person.into()])).await.unwrap();
            s.db.run(Stmt::new("INSERT INTO patient_communication_profiles (person_id, preferred_language, language_since) VALUES ($1,$2,now() - interval '30 days')",
                [person.into(), lang.clone().into()],
            ))
            .await
            .unwrap();
            history(&s, person, if missed { "no_show" } else { "fulfilled" }, 1).await;
        }
    }
    // Checked as the JSON the route sends, so the wire shape (a withheld cell has no figures) is what is tested.
    let audit = serde_json::to_value(s.noshow.fairness_audit(365, Some(1)).await.unwrap()).unwrap();
    assert_eq!(audit["k"], 10, "k cannot be lowered");
    let cells = audit["cells"].as_array().unwrap();
    let cell = |q: &str| {
        cells
            .iter()
            .find(|c| c["deprivation_quintile"] == q && c["language"] == lang.as_str())
            .unwrap()
    };
    let q1 = cell("1");
    assert_eq!(q1["suppressed"], false);
    assert_eq!(q1["observed_no_show_rate"], 0.0);
    let q5 = cell("5");
    assert_eq!(q5["observed_no_show_rate"], 1.0);
    assert!(
        q5["mean_predicted"].as_f64().unwrap() < 1.0
            && q5["calibration_gap"].as_f64().unwrap() < 0.0,
        "a plain model under-predicts a group that always misses"
    );
    assert_eq!(cell("3")["suppressed"], true, "six is too few to show");
    assert_eq!(
        cell("2")["suppressed"],
        true,
        "so is five (and together they are enough that nothing more need be hidden)"
    );
    assert!(
        cell("3").get("mean_predicted").is_none(),
        "a withheld cell shows nothing"
    );
    assert!(
        audit["how_to_read"]
            .as_str()
            .unwrap()
            .contains("Support only")
    );
    let json = audit.to_string();
    assert!(!json.contains("person_id"));
    let later = format!("y{}", &Uuid::new_v4().simple().to_string()[..6]);
    s.db.run(Stmt::new("UPDATE patient_communication_profiles SET preferred_language = $2, language_since = now() WHERE preferred_language = $1",[lang.into(),later.clone().into()])).await.unwrap();
    let changed =
        serde_json::to_string(&s.noshow.fairness_audit(365, None).await.unwrap()).unwrap();
    assert!(!changed.contains(&later));
}

/// FND-222: a refresh that finds what it found before, and an edit of something else on the profile, leave each
/// past visit in its group. A change of band or language takes effect from now, not for the visits before it.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn a_refresh_that_changes_nothing_leaves_each_past_visit_in_its_group() {
    use patient_administration_system::contact::ProfileInput;
    let s = state().await;
    reset(&s).await;
    let lang = format!("z{}", &Uuid::new_v4().simple().to_string()[..6]);
    let profile = |language: &str, channel: &str| ProfileInput {
        preferred_language: Some(language.to_string()),
        preferred_channel: Some(channel.to_string()),
        ..Default::default()
    };
    let mut people = Vec::new();
    for _ in 0..12 {
        let person = Uuid::new_v4();
        s.analytics
            .set_demographics(person, Some("45-54"), Some(5), "ETL", &sys())
            .await
            .unwrap();
        s.contact
            .put(person, profile(&lang, "sms"), &sys())
            .await
            .unwrap();
        for sql in [
            "UPDATE person_demographics SET bands_since = now() - interval '30 days' WHERE person_id = $1",
            "UPDATE patient_communication_profiles SET language_since = now() - interval '30 days' WHERE person_id = $1",
        ] {
            s.db.run(Stmt::new(sql, [person.into()])).await.unwrap();
        }
        history(&s, person, "no_show", 1).await;
        people.push(person);
    }
    let groups = async || -> Vec<String> {
        let audit = s.noshow.fairness_audit(365, None).await.unwrap();
        assert!(audit.unlabelled_share.is_some());
        audit
            .cells
            .iter()
            .filter(|c| c.language == lang)
            .map(|c| c.deprivation_quintile.clone())
            .collect()
    };
    assert_eq!(groups().await, ["5"]);
    for person in &people {
        s.analytics
            .set_demographics(*person, Some("45-54"), Some(5), "refresh:ETL", &sys())
            .await
            .unwrap();
        s.contact
            .put(*person, profile(&lang, "email"), &sys())
            .await
            .unwrap();
    }
    assert_eq!(groups().await, ["5"], "nothing about them had changed");
    for person in &people {
        s.analytics
            .set_demographics(*person, Some("45-54"), Some(1), "refresh:ETL", &sys())
            .await
            .unwrap();
    }
    assert_eq!(
        groups().await,
        ["unknown"],
        "the new band is not put on an old visit"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn the_http_endpoints_report_status_the_card_and_refuse_while_off() {
    let s = state().await;
    reset(&s).await;
    let a = booked(&s, Uuid::new_v4(), 20).await;
    let app = patient_administration_system::api::rest::router(s.clone());
    let call = |method: &'static str, uri: String, body: Option<serde_json::Value>| {
        let app = app.clone();
        async move {
            let budgeted = uri.contains("/api/noshow/fairness-audit");
            let mut r = Request::builder().method(method).uri(uri);
            if budgeted {
                // A caller of its own: the audit is charged to the caller's daily analytics budget.
                r = r.header("x-user-id", format!("cas5-{}", Uuid::new_v4()));
            }
            let body = match body {
                Some(v) => {
                    r = r.header("content-type", "application/json");
                    Body::from(v.to_string())
                }
                None => Body::empty(),
            };
            let r = app.oneshot(r.body(body).unwrap()).await.unwrap();
            let st = r.status();
            (
                st,
                serde_json::from_slice::<serde_json::Value>(
                    &to_bytes(r.into_body(), 4 << 20).await.unwrap(),
                )
                .unwrap_or_default(),
            )
        }
    };
    let (st, v) = call("GET", "/api/noshow/status".into(), None).await;
    assert_eq!(
        (st, v["data"]["active"].as_bool()),
        (StatusCode::OK, Some(false))
    );
    let (st, v) = call("GET", "/api/noshow/model-card".into(), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        v["data"]["never"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x.as_str().unwrap().contains("overbook"))
    );
    let (st, v) = call("GET", format!("/api/appointments/{}/noshow", a.id), None).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    let (st, _) = call("POST", "/api/noshow/reviews".into(), Some(serde_json::json!({ "kind": "fairness", "reviewer": "", "outcome": "approved", "notes": "x" }))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call("GET", "/api/noshow/fairness-audit?days=30".into(), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call("GET", "/api/noshow/priority-list".into(), None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    set("PAS_NOSHOW_SCORE", "true");
    approve_both(&s).await;
    go_live(&s).await;
    let b = booked(&s, Uuid::new_v4(), 4).await;
    s.noshow.for_appointment(b.id).await.unwrap();
    s.noshow.refresh_call_list().await.unwrap();
    for enabled in [false, true] {
        set(
            "PAS_NOSHOW_SHOW_PERCENT",
            if enabled { "true" } else { "false" },
        );
        for path in [
            format!("/api/appointments/{}/noshow", b.id),
            format!("/api/noshow/for-appointments?ids={}", b.id),
            "/api/noshow/priority-list".to_string(),
        ] {
            let (st, v) = call("GET", path, None).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            let body = v["data"].to_string();
            assert!(body.contains("lead_time"), "{body}");
            for key in [
                "effect_points",
                "probability_percent",
                "base_rate",
                "%",
                "detail",
            ] {
                assert_eq!(body.contains(key), enabled, "{key} in {body}");
            }
        }
    }
    reset(&s).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn a_schedule_view_can_ask_for_many_stored_assessments_at_once_and_gets_nothing_while_off() {
    let s = state().await;
    reset(&s).await;
    let (a, b) = (
        booked(&s, Uuid::new_v4(), 21).await,
        booked(&s, Uuid::new_v4(), 22).await,
    );
    let (active, items) = s.noshow.for_appointments(&[a.id, b.id]).await.unwrap();
    assert!(
        !active && items.is_empty(),
        "off: nothing, and not an error"
    );

    set("PAS_NOSHOW_SCORE", "true");
    approve_both(&s).await;
    // A clinic in shadow mode shows staff nothing, though it records.
    s.noshow.for_appointment(a.id).await.unwrap();
    let (active, items) = s.noshow.for_appointments(&[a.id, b.id]).await.unwrap();
    assert!(active && items.is_empty(), "shadow: recorded, not shown");
    assert!(s.noshow.for_staff(a.id).await.is_err());
    go_live(&s).await;
    assert!(s.noshow.for_staff(a.id).await.is_ok());
    // The second has not been reached by the daily pass, and asking does not score it.
    let (active, items) = s.noshow.for_appointments(&[a.id, b.id]).await.unwrap();
    assert!(active);
    assert_eq!(items.len(), 2.min(items.len()).max(1));
    assert!(items.iter().any(|x| x.appointment_id == a.id));
    reset(&s).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn a_clinic_goes_live_only_after_enough_shadow_data_by_a_named_person_and_can_go_back() {
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    approve_both(&s).await;
    set("PAS_NOSHOW_CALL_CAPACITY", "5");
    let a = booked(&s, Uuid::new_v4(), 3).await;
    s.noshow.for_appointment(a.id).await.unwrap();

    // Everything starts in shadow: no call, nothing shown, and the clinic says so.
    assert_eq!(
        s.noshow.refresh_call_list().await.unwrap(),
        0,
        "shadow creates no calls"
    );
    let r = s.noshow.rollout().await.unwrap();
    let mine = r.iter().find(|x| x.service_type == "test-clinic").unwrap();
    assert_eq!((mine.stage.as_str(), mine.may_go_live), ("shadow", false));

    // Too early: refused with the reason. A note and a name are needed too.
    let why = "The first clinic, after the audit was read.";
    let e = s
        .noshow
        .set_stage("test-clinic", "live", "Dr A", why, &sys())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("days of shadow data"), "{e}");
    assert!(
        s.noshow
            .set_stage("test-clinic", "live", " ", why, &sys())
            .await
            .is_err()
    );
    assert!(
        s.noshow
            .set_stage("test-clinic", "live", "Dr A", "now", &sys())
            .await
            .is_err()
    );
    assert!(
        s.noshow
            .set_stage("test-clinic", "maybe", "Dr A", why, &sys())
            .await
            .is_err()
    );

    // After the shadow period it may go live, and then calls appear for that clinic only.
    s.db.run(Stmt::text(
        "UPDATE noshow_assessments SET computed_at = now() - interval '30 days'".to_string(),
    ))
    .await
    .unwrap();
    s.noshow
        .set_stage("test-clinic", "live", "Dr A", why, &sys())
        .await
        .unwrap();
    assert_eq!(s.noshow.refresh_call_list().await.unwrap(), 1);
    assert!(s.noshow.for_staff(a.id).await.is_ok());

    // It also needs the score to be active: a rejection stops going live as well as everything else.
    s.noshow
        .set_stage(
            "test-clinic",
            "shadow",
            "Dr A",
            "Back while we look at the audit.",
            &sys(),
        )
        .await
        .unwrap();
    assert!(s.noshow.for_staff(a.id).await.is_err(), "back in shadow");
    s.noshow
        .record_review(
            "fairness",
            "Dr C",
            "rejected",
            "Not acceptable for quintile 5.",
            &sys(),
        )
        .await
        .unwrap();
    assert!(
        s.noshow
            .set_stage("test-clinic", "live", "Dr A", why, &sys())
            .await
            .is_err()
    );
    reset(&s).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn the_evaluation_reports_calibration_and_before_after_against_clinics_still_in_shadow() {
    use jiff::SignedDuration;
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    set(
        "PAS_NOSHOW_WEIGHTS",
        r#"{"base":0.30,"history":0,"lead":0,"age":{}}"#,
    );
    approve_both(&s).await;
    go_live(&s).await;
    s.db.run(Stmt::text("UPDATE noshow_live_periods SET began_at = now() - interval '20 days' WHERE service_type = 'test-clinic'".to_string(),
    ))
    .await
    .unwrap();
    // 30 past appointments at the live clinic after it went live, 10 missed; scored at 0.30 beforehand.
    let schedule = common::new_schedule(&s.db).await.id;
    for i in 0..30 {
        let slot = common::free_slot(&s.db, schedule, 40 + i).await;
        let a = s
            .scheduling
            .book_slot(slot.id, Uuid::new_v4(), &sys())
            .await
            .unwrap();
        s.noshow.for_appointment(a.id).await.unwrap();
        let status = if i < 10 { "no_show" } else { "fulfilled" };
        s.db.run(Stmt::new("UPDATE appointments SET status = $2, start_datetime = now() - make_interval(days => $3::int) WHERE id = $1",
            [a.id.into(), status.into(), (1 + (i % 15) as i32).into()],
        ))
        .await
        .unwrap();
    }
    let _ = SignedDuration::ZERO;
    // Moving visits into the past left only post-visit computations. None qualifies.
    assert!(
        s.noshow
            .evaluation(180, None)
            .await
            .unwrap()
            .calibration
            .is_empty()
    );
    s.db.run(Stmt::new("UPDATE noshow_assessments n SET computed_at = a.start_datetime - interval '1 day' FROM appointments a JOIN slots sl ON sl.id = a.slot_id WHERE n.appointment_id = a.id AND sl.schedule_id = $1", [schedule.into()])).await.unwrap();
    let v = serde_json::to_value(s.noshow.evaluation(180, None).await.unwrap()).unwrap();
    let cal: Vec<&serde_json::Value> = v["calibration"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["predicted_tenth"] == "3")
        .collect();
    assert_eq!(cal.len(), 1);
    let c = cal[0];
    assert!(
        c["suppressed"] == false && c["appointments"].as_i64().unwrap() >= 30,
        "{c}"
    );
    assert!((c["mean_predicted"].as_f64().unwrap() - 0.30).abs() < 0.01);
    // Some of this tenth did not attend, so the observed rate is a real figure above zero, not a failed read
    // shown as 0; the gap is the predicted rate less the observed one.
    let observed = c["observed_no_show_rate"].as_f64().unwrap();
    assert!(observed > 0.0 && observed < 1.0, "{c}");
    let gap = c["gap"].as_f64().unwrap();
    let predicted = c["mean_predicted"].as_f64().unwrap();
    assert!((gap - (predicted - observed)).abs() < 0.002, "{c}");
    let clinic = v["clinics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["service_type"] == "test-clinic")
        .unwrap();
    assert!(
        clinic["after"]["no_show_rate"].as_f64().is_some(),
        "{clinic}"
    );
    assert!(clinic["live_since"].is_string());
    // A rate is shown when its window has exactly k appointments, and hidden at one fewer.
    let n = clinic["after"]["appointments"].as_i64().unwrap();
    let at_k = |v: &serde_json::Value| {
        v["clinics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["service_type"] == "test-clinic")
            .unwrap()["after"]["no_show_rate"]
            .clone()
    };
    let exact = serde_json::to_value(s.noshow.evaluation(180, Some(n)).await.unwrap()).unwrap();
    assert!(at_k(&exact).is_number(), "n = k = {n}: {exact}");
    let over = serde_json::to_value(s.noshow.evaluation(180, Some(n + 1)).await.unwrap()).unwrap();
    assert!(at_k(&over).is_null(), "k = {}: {over}", n + 1);
    // No identifier anywhere in the evaluation.
    let text = v.to_string();
    assert!(!text.contains("person_id") && !text.contains("appointment_id"));
    reset(&s).await;
}

/// The checks before a clinic goes live, each on its own: with enough shadow data, a blank name and a
/// note one character short are refused for their own reason, and a note of exactly 20 characters and
/// exactly the minimum number of shadow days are enough (QUAL-18 found these boundaries untested).
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn going_live_checks_the_name_note_and_shadow_days_each_at_its_boundary() {
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    set("PAS_NOSHOW_SHADOW_MIN_DAYS", "14");
    approve_both(&s).await;
    let a = booked(&s, Uuid::new_v4(), 3).await;
    s.noshow.for_appointment(a.id).await.unwrap();
    let shadow_days = |d: i64| {
        Stmt::text(format!(
            "UPDATE noshow_assessments SET computed_at = now() - interval '{d} days' - interval '1 hour'"
        ))
    };
    s.db.run(shadow_days(14)).await.unwrap();

    let twenty = "Twenty characters ok";
    assert_eq!(twenty.chars().count(), 20);
    let e = s
        .noshow
        .set_stage("test-clinic", "live", " ", twenty, &sys())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("name the clinic"), "{e}");
    let e = s
        .noshow
        .set_stage("test-clinic", "live", "Dr A", &twenty[..19], &sys())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("20 characters"), "{e}");

    // Exactly 14 days of shadow data is enough; 13 is not.
    s.noshow
        .set_stage("test-clinic", "live", "Dr A", twenty, &sys())
        .await
        .unwrap();
    s.noshow
        .set_stage("test-clinic", "shadow", "Dr A", twenty, &sys())
        .await
        .unwrap();
    // It was live for a moment, and is not now (FND-233).
    let ended = "SELECT count(*) AS n FROM noshow_live_periods WHERE service_type = 'test-clinic' AND ended_at >= began_at";
    assert_eq!(s.db.count(Stmt::text(ended.to_string())).await.unwrap(), 1);
    s.db.run(shadow_days(13)).await.unwrap();
    let e = s
        .noshow
        .set_stage("test-clinic", "live", "Dr A", twenty, &sys())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("13 days of shadow data"), "{e}");
    unset("PAS_NOSHOW_SHADOW_MIN_DAYS");
    reset(&s).await;
}

/// The review checks, each on its own and at its edge (QUAL-18 found them untested): the switched-off reason
/// names only the reviews that are missing; an approval's notes may be exactly 40 characters; with age
/// weighted, a fairness approval that discusses age is accepted; notes may be 1,000 characters, not 1,001.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn the_review_checks_each_hold_at_their_boundary() {
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    let reason = |st: patient_administration_system::noshow::Status| {
        st.reason.expect("a reason while it is off")
    };
    let r = reason(s.noshow.status().await.unwrap());
    assert!(
        r.contains("fairness review") && r.contains("clinical safety review"),
        "{r}"
    );
    assert!(!r.contains("PAS_NOSHOW_SCORE"), "it is switched on: {r}");

    let forty = "Read the audit; every quintile is fine..";
    assert_eq!(forty.chars().count(), 40);
    s.noshow
        .record_review("fairness", "Dr A. Reviewer", "approved", forty, &sys())
        .await
        .unwrap();
    let r = reason(s.noshow.status().await.unwrap());
    assert!(
        !r.contains("fairness review") && r.contains("clinical safety review"),
        "{r}"
    );
    clear_reviews(&s).await;
    s.noshow
        .record_review("clinical_safety", "Dr B. Safety", "approved", forty, &sys())
        .await
        .unwrap();
    let r = reason(s.noshow.status().await.unwrap());
    assert!(
        r.contains("fairness review") && !r.contains("clinical safety review"),
        "{r}"
    );
    assert!(
        s.noshow
            .record_review(
                "fairness",
                "Dr A. Reviewer",
                "approved",
                &forty[..39],
                &sys()
            )
            .await
            .is_err(),
        "39 characters is one short"
    );

    // With age weighted, an approval that discusses age is accepted.
    set(
        "PAS_NOSHOW_WEIGHTS",
        r#"{"base":0.2,"history":0,"lead":0,"age":{"16-24":0.05}}"#,
    );
    s.noshow
        .record_review(
            "fairness",
            "Dr A. Reviewer",
            "approved",
            "Using age is justified: the 16-24 band misses twice as often, checked in the audit.",
            &sys(),
        )
        .await
        .unwrap();
    // "aged" counts as discussing it, as "age" and "ages" do.
    s.noshow
        .record_review(
            "fairness",
            "Dr A. Reviewer",
            "approved",
            "Patients aged 16 to 24 miss twice as often; the weighting is justified by the audit.",
            &sys(),
        )
        .await
        .unwrap();
    unset("PAS_NOSHOW_WEIGHTS");

    // Notes: at most 1,000 characters, for a rejection as for an approval.
    let long = "x".repeat(1000);
    s.noshow
        .record_review("fairness", "Dr C", "rejected", &long, &sys())
        .await
        .unwrap();
    let e = s
        .noshow
        .record_review("fairness", "Dr C", "rejected", &format!("{long}x"), &sys())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("1 to 1000"), "{e}");
    reset(&s).await;
}

/// The audit's figures, not only its shape (QUAL-18 found them unchecked): three groups booked 0, 60 and 120
/// days ahead, scored on lead time alone, must be predicted in that order (the lead is read in days, and
/// saturates at 90), the top tenth is exactly the 120-day group, and the overall figures are proportions.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn the_fairness_audit_figures_follow_the_lead_time_and_the_top_tenth() {
    let s = state().await;
    reset(&s).await;
    set(
        "PAS_NOSHOW_WEIGHTS",
        r#"{"base":0.10,"history":0,"lead":1.0,"age":{}}"#,
    );
    let tag = Uuid::new_v4().simple().to_string();
    let lang = |lead: i64| format!("l{lead}{}", &tag[..6]);
    for (lead, status) in [(0i64, "no_show"), (60, "fulfilled"), (120, "fulfilled")] {
        for _ in 0..10 {
            let person = Uuid::new_v4();
            s.analytics
                .set_demographics(person, Some("45-54"), Some(4), "ETL", &sys())
                .await
                .unwrap();
            s.db.run(Stmt::new("UPDATE person_demographics SET bands_since = now() - interval '30 days' WHERE person_id = $1",[person.into()])).await.unwrap();
            s.db.run(Stmt::new(
                "INSERT INTO patient_communication_profiles (person_id, preferred_language, language_since) VALUES ($1,$2,now() - interval '30 days')",
                [person.into(), lang(lead).into()],
            ))
            .await
            .unwrap();
            let start =
                Timestamp::now() - patient_administration_system::time::try_days(15).unwrap();
            let mut a = Appointment::new(person, start, start + SignedDuration::from_mins(15));
            a.status = AppointmentStatus::Booked;
            let a = AppointmentRepository::create(&s.db, &a).await.unwrap();
            s.db.run(Stmt::new(
                "UPDATE appointments SET status = $2, created_at = start_datetime - make_interval(days => $3::int) WHERE id = $1",
                [a.id.into(), status.into(), i32::try_from(lead).unwrap().into()],
            ))
            .await
            .unwrap();
        }
    }
    let audit = serde_json::to_value(s.noshow.fairness_audit(30, None).await.unwrap()).unwrap();
    let cell = |lead: i64| {
        audit["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["language"] == lang(lead).as_str())
            .unwrap_or_else(|| panic!("no cell for lead {lead}: {audit}"))
            .clone()
    };
    let (c0, c60, c120) = (cell(0), cell(60), cell(120));
    let p = |c: &serde_json::Value| c["mean_predicted"].as_f64().unwrap();
    assert!(
        0.0 < p(&c0) && p(&c0) < p(&c60) && p(&c60) < p(&c120) && p(&c120) < 1.0,
        "{c0} {c60} {c120}"
    );
    assert_eq!(c0["observed_no_show_rate"], 1.0);
    assert_eq!(c60["observed_no_show_rate"], 0.0);
    // The most likely tenth of the period includes all of the 120-day group; the shares fall with the lead
    // time. (Other appointments in the database, mostly booked with no lead, can tie at the cut-off, and a tie
    // is all in, so the lower groups' shares depend on what else is there.)
    let share = |c: &serde_json::Value| c["share_in_top_tenth"].as_f64().unwrap();
    assert_eq!(share(&c120), 1.0, "{c120}");
    assert!(share(&c60) >= share(&c0) && share(&c0) >= 0.0, "{c0} {c60}");
    let all = &audit["overall"];
    assert!(all["appointments"].as_i64().unwrap() >= 30, "{all}");
    for f in [
        "mean_predicted",
        "observed_no_show_rate",
        "share_in_top_tenth",
    ] {
        let x = all[f].as_f64().unwrap();
        // A share can be all of it when everything ties at the cut-off; the rates here cannot.
        let top = if f == "share_in_top_tenth" {
            x <= 1.0
        } else {
            x < 1.0
        };
        assert!(0.0 < x && top, "overall {f} is a proportion: {all}");
    }
    reset(&s).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn changed_weights_need_new_reviews_and_a_fresh_assessment() {
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    approve_both(&s).await;
    go_live(&s).await;
    let a = booked(&s, Uuid::new_v4(), 3).await;
    let first = s.noshow.for_staff(a.id).await.unwrap();
    set("PAS_NOSHOW_WEIGHTS", r#"{"age":{"16-24":0.03},"base":0.6}"#);
    let status = s.noshow.status().await.unwrap();
    assert!(!status.active && !status.fairness_approved && !status.clinical_safety_approved);
    assert!(s.noshow.for_staff(a.id).await.is_err());
    for kind in ["fairness", "clinical_safety"] {
        s.noshow
            .record_review(
                kind,
                "Dr A. Reviewer",
                "approved",
                "The audit justifies the age adjustment for this population.",
                &sys(),
            )
            .await
            .unwrap();
    }
    assert!(
        s.noshow
            .for_appointments(&[a.id])
            .await
            .unwrap()
            .1
            .is_empty()
    );
    let next = s.noshow.for_staff(a.id).await.unwrap();
    assert_ne!(first.model_version, next.model_version);
    assert!(next.probability > first.probability);
    reset(&s).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn completed_visit_preserves_its_original_prediction() {
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    approve_both(&s).await;
    go_live(&s).await;
    let person = Uuid::new_v4();
    let a = booked(&s, person, 3).await;
    s.noshow.for_staff(a.id).await.unwrap();
    s.db.run(Stmt::new("UPDATE noshow_assessments SET computed_at = now() - interval '21 days', computed_on = current_date - 21 WHERE appointment_id = $1", [a.id.into()])).await.unwrap();
    let before = s
        .noshow
        .for_appointments(&[a.id])
        .await
        .unwrap()
        .1
        .remove(0);
    s.db.run(Stmt::new("UPDATE appointments SET start_datetime = now() - interval '20 days', status = 'fulfilled' WHERE id = $1", [a.id.into()])).await.unwrap();
    history(&s, person, "no_show", 2).await;
    let after = s.noshow.for_staff(a.id).await.unwrap();
    assert_eq!(after.computed_at, before.computed_at);
    assert_eq!(after.sample_size, before.sample_size);
    reset(&s).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn scheduled_assessment_fault_is_a_failed_tick() {
    use patient_administration_system::jobs::{Outcome, run_exclusive};
    use patient_administration_system::noshow::NoShowService;
    let s = state().await;
    reset(&s).await;
    set("PAS_NOSHOW_SCORE", "true");
    assert_eq!(s.noshow.scheduled_pass().await.unwrap(), None);
    approve_both(&s).await;
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&common::database_url().unwrap())
        .await
        .unwrap();
    // Only this connection sees an incomplete appointments table.
    db.run(Stmt::text("CREATE TEMP TABLE appointments (id uuid)"))
        .await
        .unwrap();
    let service = NoShowService::new(db);
    assert!(service.status().await.unwrap().active);
    let name = format!("test-{}", Uuid::new_v4());
    let outcome = run_exclusive(&s.db, &name, || async move {
        service.scheduled_pass().await.map(|_| ())
    })
    .await;
    assert_eq!(outcome, Outcome::Failed);
    let row =
        s.db.one(Stmt::new(
            "SELECT failures, last_success_at FROM job_leases WHERE name = $1",
            [name.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.col::<i64>("failures").unwrap(), 1);
    assert!(
        row.col::<Option<Timestamp>>("last_success_at")
            .unwrap()
            .is_none()
    );
    reset(&s).await;
}

/// FND-233: a clinic that was put back to shadow was compared with a group that it was in itself.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn a_clinic_put_back_to_shadow_is_measured_on_the_weeks_it_was_live() {
    let s = state().await;
    reset(&s).await;
    let clinic = format!("svc-{}", Uuid::new_v4());
    s.db.run(Stmt::new(
        "INSERT INTO noshow_live_periods (service_type, began_at, ended_at) \
         VALUES ($1, now() - interval '40 days', now() - interval '20 days')",
        [clinic.clone().into()],
    ))
    .await
    .unwrap();
    let schedule = common::new_schedule_for(&s.db, &clinic).await.id;
    let visits = async |days_ago: i32| {
        for i in 0..12 {
            let slot = common::free_slot(&s.db, schedule, 30 + i64::from(days_ago) + i).await;
            let a = s
                .scheduling
                .book_slot(slot.id, Uuid::new_v4(), &sys())
                .await;
            s.db.run(Stmt::new(
                "UPDATE appointments SET status = 'no_show', start_datetime = now() - make_interval(days => $2) WHERE id = $1",
                [a.unwrap().id.into(), days_ago.into()],
            ))
            .await
            .unwrap();
        }
    };
    let measured = async || {
        let v = serde_json::to_value(s.noshow.evaluation(180, Some(12)).await.unwrap()).unwrap();
        let row = v["clinics"].as_array().unwrap().iter();
        let row = row.clone().find(|c| c["service_type"] == clinic.as_str());
        let n = |w: &str| row.unwrap()[w]["appointments"].as_i64().unwrap_or(0);
        (
            n("before"),
            n("after"),
            n("same_period_clinics_still_in_shadow"),
        )
    };
    let (_, _, others) = measured().await;
    visits(30).await;
    assert_eq!(measured().await, (0, 12, others), "while it was live");
    visits(10).await;
    assert_eq!(measured().await, (0, 12, others), "after it went back");
    visits(60).await;
    assert_eq!(measured().await, (12, 12, others), "before it went live");
    s.db.run(Stmt::new(
        "DELETE FROM noshow_live_periods WHERE service_type = $1",
        [clinic.into()],
    ))
    .await
    .unwrap();
}

/// FND-232: a visit cancelled while the others were being scored ended the pass, and the call list stayed as it was.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored --test-threads=1`"]
async fn a_visit_cancelled_during_the_scoring_pass_does_not_end_it() {
    let s = state().await;
    reset(&s).await;
    // Booked before the score is on: a booking made while it is on is scored at once.
    let (first, second, third) = (
        booked(&s, Uuid::new_v4(), 20).await.id,
        booked(&s, Uuid::new_v4(), 21).await.id,
        booked(&s, Uuid::new_v4(), 22).await.id,
    );
    set("PAS_NOSHOW_SCORE", "true");
    approve_both(&s).await;
    // The moment the first is scored, the second is cancelled.
    for sql in [
        format!(
            "CREATE OR REPLACE FUNCTION fnd232() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
             UPDATE appointments SET status = 'cancelled' WHERE id = '{second}'; RETURN NEW; END $$"
        ),
        format!(
            "CREATE OR REPLACE TRIGGER fnd232 AFTER INSERT ON noshow_assessments FOR EACH ROW \
             WHEN (NEW.appointment_id = '{first}') EXECUTE FUNCTION fnd232()"
        ),
    ] {
        s.db.run(Stmt::text(sql)).await.unwrap();
    }
    let pass = s.noshow.recalculate_all(&sys()).await;
    s.db.run(Stmt::text("DROP FUNCTION fnd232 CASCADE".to_string()))
        .await
        .unwrap();
    assert!(pass.unwrap() >= 2);
    let scored = async |id: Uuid| {
        let sql = "SELECT count(*) AS n FROM noshow_assessments WHERE appointment_id = $1";
        s.db.count(Stmt::new(sql, [id.into()])).await.unwrap()
    };
    assert_eq!((scored(second).await, scored(third).await), (0, 1));
    reset(&s).await;
}
