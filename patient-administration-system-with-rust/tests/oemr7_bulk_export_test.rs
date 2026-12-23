//! OEMR-7 and OFH-9 (FR-243): a FHIR bulk export is queued, built in the background, kept encrypted, expires, and is
//! logged; patients are pseudonymised and free text left out. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::fhir::fhir_router;
use patient_administration_system::api::rest::router;
use patient_administration_system::db::repositories::appointment::AppointmentRepository;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Pool, Stmt};
use patient_administration_system::exports::{self, Keys};
use patient_administration_system::models::appointment::Appointment;
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="; // bytes 0..32

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    user: &str,
    prefer: bool,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-user-id", user);
    if prefer {
        req = req.header("prefer", "respond-async");
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), 64 << 20).await.unwrap().to_vec();
    (status, headers, body)
}

fn path_of(url: &str) -> String {
    let i = url.find("/fhir/").unwrap();
    url[i..].to_string()
}

async fn audit(db: &Pool, job: Uuid, action: &str) -> i64 {
    db.one(Stmt::new(
        "SELECT count(*) AS n FROM audit_log WHERE entity_type = 'export_job' AND entity_id = $1 AND action = $2",
        [job.into(), action.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .col("n")
    .unwrap()
}

async fn count(db: &Pool, sql: &str, job: Uuid) -> i64 {
    db.one(Stmt::new(sql, [job.into()]))
        .await
        .unwrap()
        .unwrap()
        .col("n")
        .unwrap()
}

struct Setup {
    db: Pool,
    app: Router,
    keys: Keys,
    user: String,
    since: String,
}

async fn setup() -> Setup {
    // SAFETY: each test runs in its own process (nextest), so nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("PAS_EXPORT_KEY", KEY) };
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let app = router(state.clone()).merge(fhir_router(state));
    // Only what changed in the last minute, so the export stays small on a used database.
    let since = (Timestamp::now() - SignedDuration::from_mins(1)).to_string();
    Setup {
        db,
        app,
        keys: Keys::from_env().unwrap(),
        user: format!("warehouse-{}", Uuid::new_v4().simple()),
        since,
    }
}

/// Kick off an export of `types`; its status path and id.
async fn kick_off(s: &Setup, types: &str) -> (String, Uuid) {
    let uri = format!("/fhir/$export?_type={types}&_since={}", s.since);
    let (st, h, _) = send(&s.app, "GET", &uri, &s.user, true).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let status_url = path_of(h[header::CONTENT_LOCATION].to_str().unwrap());
    let job = status_url.rsplit('/').next().unwrap().parse().unwrap();
    (status_url, job)
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_bulk_export_is_queued_sealed_pseudonymised_and_logged() {
    let s = setup().await;
    let (db, app, user) = (&s.db, &s.app, s.user.as_str());
    // An appointment with free text, changed before the export.
    let person = Uuid::new_v4();
    let start = Timestamp::now() + SignedDuration::from_hours(48);
    let mut a = Appointment::new(person, start, start + SignedDuration::from_mins(30));
    a.reason = Some("SECRET-REASON chest pain".to_string());
    AppointmentRepository::create(db, &a).await.unwrap();
    // The row's time is this process's clock and the export's cut-off is the database's `now()`; a database
    // clock a few milliseconds behind (a container VM) would put the row after the cut-off. Use the database's.
    db.run(Stmt::new(
        "UPDATE appointments SET updated_at = now() - interval '1 second' WHERE id = $1",
        [a.id.into()],
    ))
    .await
    .unwrap();

    // Without Prefer: respond-async, or with a type this export does not hold, it is refused.
    assert_eq!(
        send(app, "GET", "/fhir/$export", user, false).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(app, "GET", "/fhir/$export?_type=Patient", user, true)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );

    let (status_url, job) = kick_off(&s, "Appointment").await;
    assert_eq!(audit(db, job, "export").await, 1, "the request is logged");
    // Queued: 202 with progress. Another caller is told it does not exist.
    let (st, h, _) = send(app, "GET", &status_url, user, false).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert!(h.contains_key("x-progress") && h.contains_key(header::RETRY_AFTER));
    assert_eq!(
        send(app, "GET", &status_url, "someone-else", false).await.0,
        StatusCode::NOT_FOUND
    );

    // The background job builds it.
    while exports::run_next(db, &s.keys).await.unwrap() {}
    let (st, _, body) = send(app, "GET", &status_url, user, false).await;
    assert_eq!(st, StatusCode::OK);
    let manifest: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(manifest["requiresAccessToken"], true);
    let output = manifest["output"].as_array().unwrap().clone();
    assert!(!output.is_empty() && output.iter().all(|o| o["type"] == "Appointment"));

    // What the database holds is sealed: neither the reason nor the resource type is readable in it.
    let sealed: Vec<u8> = db
        .one(Stmt::new(
            "SELECT sealed FROM export_files WHERE job_id = $1 AND seq = 1",
            [job.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("sealed")
        .unwrap();
    let raw = String::from_utf8_lossy(&sealed);
    assert!(!raw.contains("SECRET-REASON") && !raw.contains("Appointment"));

    // Downloaded: NDJSON of R5 Appointments, ours among them, the patient pseudonymised and no free text.
    let mut found = false;
    for o in &output {
        let (st, h, body) = send(
            app,
            "GET",
            &path_of(o["url"].as_str().unwrap()),
            user,
            false,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "application/fhir+ndjson");
        let text = String::from_utf8(body).unwrap();
        assert!(!text.contains("SECRET-REASON"), "free text left the PAS");
        assert!(
            !text.contains(&person.to_string()),
            "a patient id left the PAS"
        );
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len() as i64, o["count"].as_i64().unwrap());
        for r in lines.iter().filter(|r| r["id"] == a.id.to_string()) {
            found = true;
            let p = s.keys.pseudonym(person).unwrap();
            assert_eq!(r["subject"]["reference"], format!("Patient/{p}"));
        }
    }
    assert!(
        found,
        "the appointment changed before the request is in the export"
    );
    assert_eq!(
        audit(db, job, "export").await,
        1 + output.len() as i64,
        "each download is logged"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_expired_export_is_gone_and_a_cancelled_one_is_never_built() {
    let s = setup().await;
    let (db, app, user) = (&s.db, &s.app, s.user.as_str());
    let slot_owner = Uuid::new_v4();
    // Something to export: a schedule changed just now.
    db.run(Stmt::new(
        "INSERT INTO schedules (id, owner_kind, owner_id, service_type, active, created_at, updated_at) \
         VALUES ($1, 'practitioner', $2, 'oemr7', true, now(), now())",
        [Uuid::new_v4().into(), slot_owner.into()],
    ))
    .await
    .unwrap();
    let (status_url, job) = kick_off(&s, "Schedule").await;
    while exports::run_next(db, &s.keys).await.unwrap() {}
    let (st, _, body) = send(app, "GET", &status_url, user, false).await;
    assert_eq!(st, StatusCode::OK);
    let manifest: Value = serde_json::from_slice(&body).unwrap();
    let first = path_of(manifest["output"][0]["url"].as_str().unwrap());

    // Expired: the files are gone, the status says so, and the expiry is logged.
    db.run(Stmt::new(
        "UPDATE export_jobs SET expires_at = now() - interval '1 second' WHERE id = $1",
        [job.into()],
    ))
    .await
    .unwrap();
    assert!(exports::expire(db, Timestamp::now()).await.unwrap() >= 1);
    assert_eq!(
        send(app, "GET", &status_url, user, false).await.0,
        StatusCode::GONE
    );
    assert_eq!(
        send(app, "GET", &first, user, false).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) AS n FROM export_files WHERE job_id = $1",
            job
        )
        .await,
        0
    );
    assert_eq!(audit(db, job, "expire").await, 1);

    // Cancelled before it is built: never built, gone, and the cancellation logged.
    let (second, second_id) = kick_off(&s, "Slot").await;
    assert_eq!(
        send(app, "DELETE", &second, "someone-else", false).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(app, "DELETE", &second, user, false).await.0,
        StatusCode::ACCEPTED
    );
    while exports::run_next(db, &s.keys).await.unwrap() {}
    assert_eq!(
        send(app, "GET", &second, user, false).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) AS n FROM export_files WHERE job_id = $1",
            second_id
        )
        .await,
        0
    );
    assert_eq!(audit(db, second_id, "cancel").await, 1);
}

/// The files of a finished export, by number, each read through the route a client uses.
async fn lines_of(s: &Setup, status_url: &str) -> Vec<(String, Vec<Value>)> {
    let (st, _, body) = send(&s.app, "GET", status_url, &s.user, false).await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let manifest: Value = serde_json::from_slice(&body).unwrap();
    let mut files = Vec::new();
    for o in manifest["output"].as_array().unwrap() {
        let url = path_of(o["url"].as_str().unwrap());
        let (st, _, body) = send(&s.app, "GET", &url, &s.user, false).await;
        assert_eq!(st, StatusCode::OK);
        let text = String::from_utf8(body).unwrap();
        assert!(!text.contains("SECRET"), "free text left the PAS");
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len() as i64, o["count"].as_i64().unwrap());
        files.push((o["type"].as_str().unwrap().to_string(), lines));
    }
    files
}

/// FND-69: stays and slots were exported by code that no test ran.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn stays_and_slots_are_exported_with_no_patient_and_no_free_text() {
    use patient_administration_system::db::repositories::encounter::EncounterRepository;
    use patient_administration_system::models::encounter::{Encounter, EncounterClass};
    let s = setup().await;
    let mut kept = Encounter::new(Uuid::new_v4(), EncounterClass::Outpatient);
    kept.reason = Some("SECRET-REASON chest pain".to_string());
    let removed = Encounter::new(Uuid::new_v4(), EncounterClass::Outpatient);
    for e in [&kept, &removed] {
        EncounterRepository::create(&s.db, e).await.unwrap();
    }
    let schedule = common::new_schedule(&s.db).await;
    let slot = common::free_slot(&s.db, schedule.id, 9).await;
    // Before the cut-off by the database's clock, as in the test above.
    for (sql, id) in [
        (
            "UPDATE encounters SET updated_at = now() - interval '1 second' WHERE id = $1",
            kept.id,
        ),
        (
            "UPDATE encounters SET updated_at = now() - interval '1 second', deleted_at = now() WHERE id = $1",
            removed.id,
        ),
        (
            "UPDATE slots SET updated_at = now() - interval '1 second' WHERE id = $1",
            slot.id,
        ),
    ] {
        s.db.run(Stmt::new(sql, [id.into()])).await.unwrap();
    }
    let (status_url, _) = kick_off(&s, "Slot,Encounter").await;
    while exports::run_next(&s.db, &s.keys).await.unwrap() {}
    let files = lines_of(&s, &status_url).await;
    let find = |ty: &str, id: Uuid| {
        files
            .iter()
            .filter(|(t, _)| t == ty)
            .flat_map(|(_, lines)| lines)
            .find(|r| r["id"] == id.to_string())
            .cloned()
    };
    let stay = find("Encounter", kept.id).expect("the stay is in the export");
    let pseudonym = s.keys.pseudonym(kept.person_id).unwrap();
    assert_eq!(stay["subject"]["reference"], format!("Patient/{pseudonym}"));
    assert_eq!(stay["reason"], Value::Null);
    assert_eq!(find("Encounter", removed.id), None, "a stay removed since");
    let out = find("Slot", slot.id).expect("the slot is in the export");
    assert_eq!(out["resourceType"], "Slot");
    assert_eq!(
        out["schedule"]["reference"],
        format!("Schedule/{}", schedule.id)
    );
}

/// A type with more records than one file holds, and more than one read of the database gives.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_large_export_is_split_into_files_and_repeats_nothing() {
    let s = setup().await;
    let full = exports::fhir_bulk::FILE_MAX;
    let service = format!("oemr7-{}", Uuid::new_v4().simple());
    s.db.run(Stmt::new(
        "INSERT INTO schedules (id, owner_kind, owner_id, service_type, active, created_at, updated_at) \
         SELECT gen_random_uuid(), 'practitioner', gen_random_uuid(), $1, true, now(), now() - interval '1 second' \
         FROM generate_series(1, $2::int)",
        [service.clone().into(), i32::try_from(full + 1).unwrap().into()],
    ))
    .await
    .unwrap();
    let (status_url, job) = kick_off(&s, "Schedule").await;
    let made = exports::run_next(&s.db, &s.keys).await;
    let files = lines_of(&s, &status_url).await;
    s.db.run(Stmt::new(
        "DELETE FROM schedules WHERE service_type = $1",
        [service.into()],
    ))
    .await
    .unwrap();
    assert!(made.unwrap());
    assert!(files.len() >= 2, "{} file(s)", files.len());
    assert_eq!(files[0].1.len(), full, "the first file is full");
    let ids: std::collections::BTreeSet<String> = files
        .iter()
        .flat_map(|(_, lines)| lines)
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect();
    let rows: usize = files.iter().flat_map(|(_, lines)| lines).count();
    assert_eq!(ids.len(), rows, "a record is in the export twice");
    assert!(rows > full);
    assert_eq!(
        count(
            &s.db,
            "SELECT progress AS n FROM export_jobs WHERE id = $1",
            job
        )
        .await,
        rows as i64
    );
}

/// An export that cannot be built says so, with no detail, and leaves no file; so does one altered in the database.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_export_that_fails_or_was_altered_is_not_given_out() {
    let s = setup().await;
    let (db, app, user) = (&s.db, &s.app, s.user.as_str());
    while exports::run_next(db, &s.keys).await.unwrap() {}
    for spoil in [
        "UPDATE export_jobs SET params = '{}' WHERE id = $1",
        "UPDATE export_jobs SET params = '{\"types\":[\"Slot\"],\"since\":\"soon\"}' WHERE id = $1",
        "UPDATE export_jobs SET params = '{\"types\":[\"Patient\"]}' WHERE id = $1",
    ] {
        let (status_url, job) = kick_off(&s, "Schedule").await;
        db.run(Stmt::new(spoil, [job.into()])).await.unwrap();
        assert!(exports::run_next(db, &s.keys).await.unwrap(), "{spoil}");
        let (st, _, body) = send(app, "GET", &status_url, user, false).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{spoil}");
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("the export failed; ask again"), "{text}");
        let (st, ..) = send(app, "DELETE", &status_url, user, false).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "there is nothing to cancel");
    }

    common::new_schedule(db).await;
    let (status_url, job) = kick_off(&s, "Schedule").await;
    while exports::run_next(db, &s.keys).await.unwrap() {}
    let file = format!("{}/1", status_url.replace("$export-status", "$export-file"));
    db.run(Stmt::new(
        "UPDATE export_files SET sha256 = repeat('0', 64) WHERE job_id = $1",
        [job.into()],
    ))
    .await
    .unwrap();
    let (st, _, body) = send(app, "GET", &file, user, false).await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!String::from_utf8(body).unwrap().contains("Schedule"));
    assert_eq!(audit(db, job, "export").await, 1, "it was not downloaded");
    // Cancelled by someone while it is being built: the builder may add nothing more to it.
    assert_eq!(
        send(app, "DELETE", &status_url, user, false).await.0,
        StatusCode::ACCEPTED
    );
    let late = exports::add_file(db, &s.keys, job, 2, "Schedule", 1, b"{}\n").await;
    assert!(
        matches!(late, Err(patient_administration_system::Error::Conflict(_))),
        "{late:?}"
    );
}

/// The background job builds what is queued when there is a key, and leaves it queued when there is none. A key that
/// cannot be used is a fault of the deployment, which the kick-off says.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_job_builds_with_a_key_only_and_a_bad_request_queues_nothing() {
    let _env = common::RestoreEnv::new("PAS_EXPORT_KEY");
    let s = setup().await;
    common::new_schedule(&s.db).await;
    let (status_url, _) = kick_off(&s, "Schedule").await;
    let key = |value: Option<&str>| {
        // SAFETY: as in `setup`.
        unsafe {
            match value {
                Some(v) => std::env::set_var("PAS_EXPORT_KEY", v),
                None => std::env::remove_var("PAS_EXPORT_KEY"),
            }
        }
    };
    let asked = |uri: &'static str| send(&s.app, "GET", uri, &s.user, true);
    for unusable in [None, Some("not base64!"), Some("c2hvcnQ=")] {
        key(unusable);
        let (st, _, body) = asked("/fhir/$export").await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{unusable:?}");
        assert!(String::from_utf8(body).unwrap().contains("PAS_EXPORT_KEY"));
        exports::tick(&s.db).await.unwrap();
        assert_eq!(
            send(&s.app, "GET", &status_url, &s.user, false).await.0,
            StatusCode::ACCEPTED,
            "still waiting"
        );
    }
    key(Some(KEY));
    exports::tick(&s.db).await.unwrap();
    assert!(!lines_of(&s, &status_url).await.is_empty());
    for bad in [
        "/fhir/$export?_type=Patient",
        "/fhir/$export?_since=yesterday",
        "/fhir/$export?_since=2999-01-01T00:00:00Z",
        "/fhir/$export?_outputFormat=text/csv",
        "/fhir/$export?patient=1",
    ] {
        assert_eq!(asked(bad).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let unreadable = Request::get("/fhir/$export")
        .header(
            "prefer",
            axum::http::HeaderValue::from_bytes(b"\xff").unwrap(),
        )
        .body(Body::empty())
        .unwrap();
    let res = s.app.clone().oneshot(unreadable).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        format!("{:?}", s.keys),
        "Keys(..)",
        "a key is never printed"
    );
}
