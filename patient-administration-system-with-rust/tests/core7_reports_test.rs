//! CORE-7: activity and performance reporting. Needs PostgreSQL: `cargo test -- --ignored`.
//!
//! Each test builds its data inside a day of its own, years ahead, so other data cannot change its counts.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::slot::SlotRepository;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::models::appointment::{Appointment, CancellationReason};
use patient_administration_system::models::schedule::Slot;
use patient_administration_system::reports::GroupBy;
use tower::ServiceExt;
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

struct W {
    s: AppState,
    day: Timestamp,
    a: Uuid,
    b: Uuid,
    appts: Vec<Appointment>,
}

/// Schedule A has ten slots on the day and seven appointments, in every outcome; schedule B has four free slots.
async fn world() -> W {
    let s = common::build_state(&common::database_url().unwrap()).await;
    // A random day far ahead that no earlier run used: the report counts everything on the day, and on a
    // long-lived database two runs landing on the same day (likely after a few hundred) would see each other.
    let day = loop {
        let d = 4000 + (Uuid::new_v4().as_u128() % 20_000) as i64;
        let day = (Timestamp::now() + patient_administration_system::time::try_days(d).unwrap())
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .date()
            .at(8, 0, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp();
        let used = s
            .db
            .one(Stmt::new("SELECT 1 AS used FROM (SELECT start_datetime FROM slots UNION ALL SELECT start_datetime FROM appointments) x WHERE start_datetime >= $1 AND start_datetime < $2 LIMIT 1",
                [day.into(), (day + patient_administration_system::time::days(1)).into()],
            ))
            .await
            .unwrap();
        if used.is_none() {
            break day;
        }
    };
    let a = common::new_schedule_for(
        &s.db,
        &format!("A{}", &Uuid::new_v4().simple().to_string()[..6]),
    )
    .await
    .id;
    let b = common::new_schedule_for(
        &s.db,
        &format!("B{}", &Uuid::new_v4().simple().to_string()[..6]),
    )
    .await
    .id;
    let mut slots_a = Vec::new();
    for i in 0..10 {
        let st = day + SignedDuration::from_mins(i * 20);
        slots_a.push(
            SlotRepository::create(&s.db, &Slot::new(a, st, st + SignedDuration::from_mins(20)))
                .await
                .unwrap()
                .id,
        );
    }
    for i in 0..4 {
        let st = day + SignedDuration::from_mins(i * 20);
        SlotRepository::create(&s.db, &Slot::new(b, st, st + SignedDuration::from_mins(20)))
            .await
            .unwrap();
    }
    let mut appts = Vec::new();
    for slot in slots_a.iter().take(7) {
        appts.push(
            s.scheduling
                .book_slot(*slot, Uuid::new_v4(), &sys())
                .await
                .unwrap(),
        );
    }
    // 0, 1 stay booked; 2 arrives; 3 is completed; 4 misses; 5 and 6 cancel (early, then late).
    s.scheduling.check_in(appts[2].id, &sys()).await.unwrap();
    s.scheduling.check_in(appts[3].id, &sys()).await.unwrap();
    s.scheduling.complete(appts[3].id, &sys()).await.unwrap();
    s.scheduling
        .mark_no_show(appts[4].id, &sys())
        .await
        .unwrap();
    for i in [5, 6] {
        s.scheduling
            .cancel(appts[i].id, CancellationReason::PatientRequest, &sys())
            .await
            .unwrap();
    }
    s.db.run(Stmt::new(
        "UPDATE appointments SET notice_days = 1 WHERE id = $1",
        [appts[6].id.into()],
    ))
    .await
    .unwrap();
    // Booked 10, 10, 20, 20, 30, 40 and 50 days before the visit.
    for (a, days) in appts.iter().zip([10, 10, 20, 20, 30, 40, 50]) {
        s.db.run(Stmt::new("UPDATE appointments SET created_at = start_datetime - make_interval(days => $2::int) WHERE id = $1",
            [a.id.into(), days.into()],
        ))
        .await
        .unwrap();
    }
    W {
        s,
        day,
        a,
        b,
        appts,
    }
}

impl W {
    fn window(&self) -> (Timestamp, Timestamp) {
        (
            self.day - SignedDuration::from_hours(8),
            self.day + SignedDuration::from_hours(15),
        )
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn outcomes_reconcile_and_utilization_is_busy_over_total_per_schedule() {
    let w = world().await;
    let (from, to) = w.window();
    let r =
        w.s.reports
            .clinic_activity(Some(from), Some(to), GroupBy::Schedule)
            .await
            .unwrap();
    let a = r
        .rows
        .iter()
        .find(|x| x.key == w.a.to_string())
        .expect("schedule A");
    assert_eq!(
        (
            a.booked,
            a.attended,
            a.did_not_attend,
            a.cancelled_early,
            a.cancelled_late,
            a.total
        ),
        (2, 2, 1, 1, 1, 7)
    );
    assert_eq!(
        a.booked + a.attended + a.did_not_attend + a.cancelled_early + a.cancelled_late,
        a.total,
        "the outcomes of a row add up to its total"
    );
    // 10 slots; busy = 2 booked + 1 arrived + 1 completed (a miss and a cancel free the slot).
    assert_eq!((a.slots, a.busy_slots, a.utilization), (10, 4, Some(0.4)));
    assert!(a.service.as_deref().unwrap().starts_with('A'));
    let b = r
        .rows
        .iter()
        .find(|x| x.key == w.b.to_string())
        .expect("schedule B has slots but no appointments");
    assert_eq!(
        (b.total, b.slots, b.busy_slots, b.utilization),
        (0, 4, 0, Some(0.0))
    );
    assert_eq!(
        r.total_appointments,
        r.rows.iter().fold(0_i64, |total, x| total + x.total)
    );
    assert_eq!(r.total_appointments, 7);
    assert_eq!((r.total_slots, r.busy_slots), (14, 4));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn grouping_by_day_gives_the_same_counts_in_one_row() {
    let w = world().await;
    let (from, to) = w.window();
    let r =
        w.s.reports
            .clinic_activity(Some(from), Some(to), GroupBy::Day)
            .await
            .unwrap();
    assert_eq!(r.rows.len(), 1);
    let d = &r.rows[0];
    assert_eq!(d.key, w.day.strftime("%Y-%m-%d").to_string());
    assert_eq!((d.total, d.slots, d.busy_slots), (7, 14, 4));
    assert_eq!(d.utilization, Some(0.286));
    assert_eq!(r.utilization, Some(0.286));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn lead_time_statistics_come_from_booking_to_visit() {
    let w = world().await;
    let (from, to) = w.window();
    let r =
        w.s.reports
            .clinic_activity(Some(from), Some(to), GroupBy::Day)
            .await
            .unwrap();
    let l = &r.lead_time_days;
    assert_eq!(l.n, 7);
    assert_eq!(l.median, Some(20.0));
    assert_eq!(l.p90, Some(50.0));
    assert_eq!(l.max, Some(50.0));
    assert_eq!(l.mean, Some(25.71));
    let _ = &w.appts;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_empty_range_counts_zero_and_has_no_rates_or_statistics() {
    let w = world().await;
    // A day nothing is ever booked on. (It used to be `w.day + 100 days`, but every run leaves slots on a
    // random day in the same years, so on a long-lived database that day eventually had some.)
    let empty_from = jiff::civil::date(1990, 1, 1)
        .at(8, 0, 0, 0)
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .unwrap()
        .timestamp();
    let r =
        w.s.reports
            .clinic_activity(
                Some(empty_from),
                Some(empty_from + patient_administration_system::time::days(1)),
                GroupBy::Schedule,
            )
            .await
            .unwrap();
    assert!(r.rows.is_empty());
    assert_eq!(
        (
            r.total_appointments,
            r.total_slots,
            r.busy_slots,
            r.utilization
        ),
        (0, 0, 0, None)
    );
    assert_eq!(r.lead_time_days.n, 0);
    let l = &r.lead_time_days;
    assert_eq!((l.mean, l.median, l.p90, l.max), (None, None, None, None));
    let csv = r.to_csv();
    let mut rdr = csv::Reader::from_reader(csv.as_bytes());
    let headers = rdr.headers().unwrap().clone();
    assert_eq!(headers.len(), 22);
    let recs: Vec<csv::StringRecord> = rdr.records().map(|rec| rec.unwrap()).collect();
    assert_eq!(
        recs.len(),
        1,
        "only the total summary row when rows is empty"
    );
    assert_eq!(&recs[0][0], "total");
    assert_eq!(&recs[0][10], "");
    assert_eq!(&recs[0][11], "0");
    assert_eq!(
        (&recs[0][12], &recs[0][13], &recs[0][14], &recs[0][15]),
        ("", "", "", "")
    );
    assert_eq!(recs[0][16].parse::<i64>().unwrap(), r.open_pathway_weeks.n);
    assert_eq!(recs[0][21].parse::<i64>().unwrap(), r.breaching_pathways);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn open_pathway_waits_are_summarised_from_the_clock() {
    let s = common::build_state(&common::database_url().unwrap()).await;
    let mut ids = Vec::new();
    for weeks in [10, 20, 30] {
        let p = s
            .rtt
            .start(Uuid::new_v4(), format!("svc-{}", Uuid::new_v4()), &sys())
            .await
            .unwrap();
        s.db.run(Stmt::new("UPDATE rtt_clock_events SET event_at = now() - make_interval(weeks => $2::int) WHERE pathway_id = $1",
            [p.id.into(), weeks.into()],
        ))
        .await
        .unwrap();
        ids.push(p.id);
    }
    let r = s
        .reports
        .clinic_activity(None, None, GroupBy::Day)
        .await
        .unwrap();
    assert!(r.open_pathway_weeks.n >= 3);
    assert!(
        r.open_pathway_weeks.max >= Some(29.0),
        "{:?}",
        r.open_pathway_weeks.max
    ); // 30 weeks ago, less the milliseconds since
    assert!(
        r.breaching_pathways >= 1,
        "30 weeks is over the 18-week target"
    );
    for id in ids {
        for sql in [
            "DELETE FROM rtt_clock_events WHERE pathway_id = $1",
            "DELETE FROM rtt_pathways WHERE id = $1",
        ] {
            s.db.run(Stmt::new(sql, [id.into()])).await.unwrap();
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_http_endpoint_gives_json_and_csv_without_identifiers_and_refuses_bad_input() {
    let w = world().await;
    let (from, to) = w.window();
    let app = patient_administration_system::api::rest::router(w.s.clone());
    let get = |uri: String| {
        let app = app.clone();
        async move {
            let r = app
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let st = r.status();
            let ct = r
                .headers()
                .get("content-type")
                .map(|v| v.to_str().unwrap().to_string())
                .unwrap_or_default();
            (
                st,
                ct,
                String::from_utf8(to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec())
                    .unwrap(),
            )
        }
    };
    let enc = |t: Timestamp| t.to_string().replace('+', "%2B");
    let q = format!("from={}&to={}", enc(from), enc(to));
    let (st, _, body) = get(format!(
        "/api/reports/clinic-activity?group_by=schedule&{q}"
    ))
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    for a in &w.appts {
        assert!(
            !body.contains(&a.id.to_string()) && !body.contains(&a.person_id.to_string()),
            "no identifier"
        );
    }
    let envelope: serde_json::Value = serde_json::from_str(&body).unwrap();
    let json = &envelope["data"];
    let (st, ct, csv) = get(format!(
        "/api/reports/clinic-activity?group_by=schedule&format=csv&{q}"
    ))
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.starts_with("text/csv"));
    let mut rdr = csv::Reader::from_reader(csv.as_bytes());
    let headers: Vec<&str> = rdr.headers().unwrap().iter().collect();
    assert_eq!(
        headers,
        [
            "key",
            "service",
            "booked",
            "attended",
            "did_not_attend",
            "cancelled_early",
            "cancelled_late",
            "total",
            "slots",
            "busy_slots",
            "utilization",
            "lead_time_n",
            "lead_time_mean",
            "lead_time_median",
            "lead_time_p90",
            "lead_time_max",
            "open_pathway_n",
            "open_pathway_mean",
            "open_pathway_median",
            "open_pathway_p90",
            "open_pathway_max",
            "breaching_pathways",
        ]
    );
    let records: Vec<csv::StringRecord> = rdr.records().map(|r| r.unwrap()).collect();
    let json_rows = json["rows"].as_array().unwrap();
    assert_eq!(records.len(), json_rows.len() + 1);
    let a_row = records
        .iter()
        .find(|r| r[0] == w.a.to_string())
        .expect("schedule A row in CSV");
    assert_eq!(
        (&a_row[7], &a_row[8], &a_row[9], &a_row[10]),
        ("7", "10", "4", "0.400")
    );
    let total_row = records.last().unwrap();
    assert_eq!(&total_row[0], "total");
    assert_eq!(
        total_row[7].parse::<i64>().unwrap(),
        json["total_appointments"].as_i64().unwrap()
    );
    assert_eq!(
        total_row[8].parse::<i64>().unwrap(),
        json["total_slots"].as_i64().unwrap()
    );
    assert_eq!(
        total_row[9].parse::<i64>().unwrap(),
        json["busy_slots"].as_i64().unwrap()
    );
    assert_eq!(
        total_row[10].parse::<f64>().ok(),
        json["utilization"].as_f64()
    );
    let check_stats = |offset: usize, key: &str| {
        assert_eq!(
            total_row[offset].parse::<i64>().unwrap(),
            json[key]["n"].as_i64().unwrap()
        );
        for (i, field) in ["mean", "median", "p90", "max"].iter().enumerate() {
            assert_eq!(
                total_row[offset + 1 + i].parse::<f64>().ok(),
                json[key][*field].as_f64(),
                "CSV vs JSON mismatch on {key}.{field}"
            );
        }
    };
    check_stats(11, "lead_time_days");
    check_stats(16, "open_pathway_weeks");
    assert_eq!(
        total_row[21].parse::<i64>().unwrap(),
        json["breaching_pathways"].as_i64().unwrap()
    );
    let (st, _, _) = get("/api/reports/clinic-activity?group_by=ward".into()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = get(format!(
        "/api/reports/clinic-activity?from={}&to={}",
        enc(to),
        enc(from)
    ))
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "to before from");
    let (st, _, _) = get(format!(
        "/api/reports/clinic-activity?from={}&to={}",
        enc(from - patient_administration_system::time::days(400)),
        enc(to)
    ))
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "a range over a year");
}
