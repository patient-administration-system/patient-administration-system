//! The three write forms and the command line, against the shared database and a peer that stands in for the
//! PAS API and `person-service`. The peer answers by the person in the form: `...1` is refused (422),
//! `...2` succeeds, `...3` answers an envelope without data.
//!
//! `#[ignore]`d like the other database tests: run with `DB_URL=… cargo test -- --ignored`.

use axa::{AppContext, Environment, Result, cli::Cli};
use axa_test::prelude::*;
use clap::Parser;
use patient_administration_system_frontend::app::App as Service;
use serial_test::serial;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

const REFUSED: &str = "00000000-0000-0000-0000-000000000001";
const SUCCEEDS: &str = "00000000-0000-0000-0000-000000000002";
const NO_DATA: &str = "00000000-0000-0000-0000-000000000003";
const NOT_FOUND: &str = "00000000-0000-0000-0000-000000000004";
const CONFLICT: &str = "00000000-0000-0000-0000-000000000005";
const FORBIDDEN: &str = "00000000-0000-0000-0000-000000000006";
const SERVER_ERR: &str = "00000000-0000-0000-0000-000000000007";
const THING: &str = "00000000-0000-0000-0000-0000000000aa";

fn answer(request: &str) -> (u16, String) {
    let path = request.lines().next().unwrap_or_default();
    if path.contains("/api/audit/reads") {
        return (
            200,
            r#"{"success":true,"data":{"recorded":true}}"#.to_string(),
        );
    }
    if request.contains(REFUSED) {
        return (
            422,
            r#"{"type":"about:blank","title":"Unprocessable","status":422,"detail":"that was refused"}"#
                .to_string(),
        );
    }
    if request.contains(NOT_FOUND) {
        return (
            404,
            r#"{"type":"about:blank","title":"Not Found","status":404,"detail":"missing"}"#
                .to_string(),
        );
    }
    if request.contains(CONFLICT) {
        return (
            409,
            r#"{"type":"about:blank","title":"Conflict","status":409,"detail":"clash"}"#
                .to_string(),
        );
    }
    if request.contains(FORBIDDEN) {
        return (
            403,
            r#"{"type":"about:blank","title":"Forbidden","status":403,"detail":"opted out"}"#
                .to_string(),
        );
    }
    if request.contains(SERVER_ERR) {
        // Empty non-JSON body also exercises the "(no message)" fallback in pas_api.
        return (500, String::new());
    }
    if request.contains(NO_DATA) {
        return (200, r#"{"success":true}"#.to_string());
    }
    let id = "00000000-0000-0000-0000-0000000000bb";
    let data = if path.contains("/api/admissions") {
        format!(
            r#"{{"admission":{{"id":"{id}","bed_id":"{id}","encounter_id":"{id}","admitted_at":"2030-07-01T08:30:00Z"}},"encounter":{{"id":"{id}","person_id":"{SUCCEEDS}"}}}}"#
        )
    } else if path.contains("/book") {
        format!(
            r#"{{"id":"{id}","person_id":"{SUCCEEDS}","slot_id":null,"start_datetime":"2030-07-01T08:30:00Z","end_datetime":"2030-07-01T09:00:00Z","status":"booked"}}"#
        )
    } else if path.contains("/api/letters/generate") {
        format!(
            r#"{{"id":"{id}","person_id":"{SUCCEEDS}","template_id":"{id}","rendered_subject":"Hello","rendered_body":"Body","channel":"post","status":"pending"}}"#
        )
    } else if path.starts_with("GET /api/persons/") {
        format!(
            r#"{{"id":"{SUCCEEDS}","active":true,"name":[{{"family":"Lovelace","given":["Ada"]}}],"gender":"female","birth_date":"1990-01-15","identifiers":[{{"value":"MRN-1"}}],"telecom":[{{"system":"phone","value":"0100"}}],"addresses":[{{"line":["1 High Street"]}}]}}"#
        )
    } else if path.starts_with("GET /api/persons?") {
        // As many people as were asked for, so a list is always as long as it can be.
        let asked: usize = path
            .split("limit=")
            .nth(1)
            .map(|rest| {
                rest.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            })
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let one = format!(
            r#"{{"id":"{SUCCEEDS}","active":true,"name":[{{"family":"Lovelace","given":["Ada"]}}]}}"#
        );
        format!("[{}]", vec![one; asked].join(","))
    } else {
        "[]".to_string()
    };
    (200, format!(r#"{{"success":true,"data":{data}}}"#))
}

async fn peer() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the peer");
    let url = format!("http://{}", listener.local_addr().expect("local addr"));
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 16384];
                let mut read = socket.read(&mut buffer).await.unwrap_or(0);
                // The body can arrive after the head.
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                if let Ok(more) = tokio::time::timeout(
                    std::time::Duration::from_millis(50),
                    socket.read(&mut buffer[read..]),
                )
                .await
                {
                    read += more.unwrap_or(0);
                }
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                let (status, body) = answer(&request);
                let response = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    url
}

struct App;

impl TestApp for App {
    async fn boot_test() -> Result<BootResult> {
        let environment = Environment::Test;
        let config = Service::config(&environment)?;
        let ctx: AppContext = Service::context(environment, config).await?;
        let router = Service::router(&ctx)?;
        Ok(BootResult {
            app_context: ctx,
            router: Some(router),
        })
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn each_form_shows_what_the_pas_answered() {
    let url = peer().await;
    // SAFETY: serialized with the other tests that set it, and set before the service reads it.
    unsafe {
        std::env::set_var("PERSON_SERVICE_URL", &url);
        std::env::set_var("PAS_API_URL", &url);
    }
    request::<App, _, _>(|request, _ctx| async move {
        for (path, extra) in [
            ("/admissions/new", ("bed_id", THING)),
            ("/appointments/new", ("slot_id", THING)),
            ("/letters/new", ("template_id", THING)),
        ] {
            for person in [REFUSED, SUCCEEDS, NO_DATA] {
                let response = request
                    .post(path)
                    .add_header("cookie", "pas_csrf=the-token")
                    .form(&[
                        ("person_id", person),
                        extra,
                        ("channel", "post"),
                        ("form_key", THING),
                        ("csrf_token", "the-token"),
                    ])
                    .await;
                response.assert_status_ok();
                let body = response.text();
                match person {
                    REFUSED => {
                        assert!(body.contains("data-status=\"error\""), "{path}: {body}");
                        assert!(
                            !body.contains("that was refused"),
                            "raw PAS error text must not reach the page: {path}: {body}"
                        );
                    }
                    NO_DATA => {
                        // Half an answer: it may have been done (FND-96).
                        assert!(body.contains("id=\"result-unknown\""), "{path}: {body}");
                        assert!(!body.contains("data-status=\"error\""), "{path}: {body}");
                        assert!(
                            !body.contains("malformed"),
                            "raw PAS error text must not reach the page: {path}: {body}"
                        );
                    }
                    _ => assert!(!body.contains("data-status=\"error\""), "{path}: {body}"),
                }
                // FND-92: a booking is confirmed with its time, on the clinic's clock.
                if path == "/appointments/new" && person == SUCCEEDS {
                    let said = "Mon 2030-07-01 09:30 → 10:00 (Europe/London)";
                    assert!(body.contains(said), "{body}");
                }
            }
        }
        let response = request.get("/appointments/new").await;
        response.assert_status_ok();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn each_form_maps_403_404_409_500_bearer_and_unknown_patient_404() {
    let url = peer().await;
    let prev_tok = std::env::var("PAS_API_TOKEN").ok();
    // SAFETY: serialized with the other tests that touch env vars; restored below.
    unsafe {
        std::env::set_var("PERSON_SERVICE_URL", &url);
        std::env::set_var("PAS_API_URL", &url);
        std::env::set_var("PAS_API_TOKEN", "test-bearer-token");
    }
    request::<App, _, _>(|request, _ctx| async move {
        for (path, extra) in [
            ("/admissions/new", ("bed_id", THING)),
            ("/appointments/new", ("slot_id", THING)),
            ("/letters/new", ("template_id", THING)),
        ] {
            for person in [NOT_FOUND, CONFLICT, FORBIDDEN, SERVER_ERR] {
                let response = request
                    .post(path)
                    .add_header("cookie", "pas_csrf=the-token")
                    .form(&[
                        ("person_id", person),
                        extra,
                        ("channel", "post"),
                        ("form_key", THING),
                        ("csrf_token", "the-token"),
                    ])
                    .await;
                response.assert_status_ok();
                let body = response.text();
                let said = match person {
                    SERVER_ERR => "id=\"result-unknown\"",
                    _ => "data-status=\"error\"",
                };
                assert!(body.contains(said), "{path}/{person}: {body}");
            }
        }
        // Unknown patient detail returns 404 (controllers/patients.rs line 47).
        let missing = request.get(&format!("/patients/{NOT_FOUND}")).await;
        missing.assert_status_not_found();

        // Empty-set and unknown-occupant model paths (ward.rs 23, bed.rs 128, patient.rs 91, occupancy.rs 74).
        let empty_wards =
            patient_administration_system_frontend::models::ward::find_wards_by_ids(&_ctx.db, &[])
                .await
                .expect("empty wards");
        assert!(empty_wards.is_empty());
        let empty_beds =
            patient_administration_system_frontend::models::bed::list_by_ward_detailed(
                &_ctx.db,
                Uuid::new_v4(),
            )
            .await
            .expect("empty ward beds");
        assert!(empty_beds.is_empty());
        let fac_id = Uuid::new_v4();
        let ward_id = Uuid::new_v4();
        let room_id = Uuid::new_v4();
        let bed_id = Uuid::new_v4();
        let enc_id = Uuid::new_v4();
        let ba_id = Uuid::new_v4();
        let not_found_uuid = Uuid::parse_str(NOT_FOUND).expect("uuid");
        let tag = &Uuid::new_v4().simple().to_string()[..8];
        sqlx::query(
            "INSERT INTO facilities (id, name, code, address, active, created_at, updated_at) \
             VALUES ($1, 'F', $2, '{}'::jsonb, true, now(), now())",
        )
        .bind(fac_id)
        .bind(format!("FF{tag}"))
        .execute(&_ctx.db)
        .await
        .expect("fac");
        sqlx::query(
            "INSERT INTO wards (id, facility_id, name, code, capacity, active, created_at, updated_at) \
             VALUES ($1, $2, 'W', $3, 10, true, now(), now())",
        )
        .bind(ward_id)
        .bind(fac_id)
        .bind(format!("FW{tag}"))
        .execute(&_ctx.db)
        .await
        .expect("ward");
        sqlx::query(
            "INSERT INTO rooms (id, ward_id, name, code, created_at, updated_at) \
             VALUES ($1, $2, 'R', $3, now(), now())",
        )
        .bind(room_id)
        .bind(ward_id)
        .bind(format!("FR{tag}"))
        .execute(&_ctx.db)
        .await
        .expect("room");
        sqlx::query(
            "INSERT INTO beds (id, room_id, name, code, status, created_at, updated_at) \
             VALUES ($1, $2, 'B', $3, 'occupied', now(), now())",
        )
        .bind(bed_id)
        .bind(room_id)
        .bind(format!("FB{tag}"))
        .execute(&_ctx.db)
        .await
        .expect("bed");
        sqlx::query(
            "INSERT INTO encounters (id, person_id, class, status, period_start, created_at, updated_at) \
             VALUES ($1, $2, 'inpatient', 'in_progress', now(), now(), now())",
        )
        .bind(enc_id)
        .bind(not_found_uuid)
        .execute(&_ctx.db)
        .await
        .expect("enc");
        sqlx::query(
            "INSERT INTO admissions (id, encounter_id, bed_id, admitted_at, created_at, updated_at) \
             VALUES ($1, $1, $2, now(), now(), now())",
        )
        .bind(enc_id)
        .bind(bed_id)
        .execute(&_ctx.db)
        .await
        .expect("admission");
        sqlx::query(
            "INSERT INTO bed_assignments (id, admission_id, encounter_id, bed_id, assigned_at, created_at, updated_at) \
             VALUES ($1, $2, $2, $3, now(), now(), now())",
        )
        .bind(ba_id)
        .bind(enc_id)
        .bind(bed_id)
        .execute(&_ctx.db)
        .await
        .expect("ba");
        let occ = patient_administration_system_frontend::models::occupancy::current_occupants_for_beds(
            &_ctx.db,
            &[bed_id],
        )
        .await
        .expect("occupants");
        assert_eq!(occ.get(&bed_id).map(|o| o.family.as_str()), Some("(unknown)"));
    })
    .await;
    // SAFETY: restore.
    unsafe {
        match prev_tok {
            Some(v) => std::env::set_var("PAS_API_TOKEN", v),
            None => std::env::remove_var("PAS_API_TOKEN"),
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn the_command_line_checks_reports_and_refuses_what_it_must() {
    let run = |arguments: &[&str]| {
        let cli = Cli::parse_from(std::iter::once("frontend").chain(arguments.iter().copied()));
        async move { Service::run(cli).await }
    };
    run(&["--environment", "test", "check"]).await.unwrap();
    run(&["--environment", "test", "db", "status"])
        .await
        .unwrap();
    run(&["--environment", "test", "db", "migrate"])
        .await
        .unwrap();
    run(&["--environment", "test", "task"]).await.unwrap();
    // `health` is answered before the database is opened; nothing listens on port 1.
    assert!(
        run(&["--environment", "test", "health", "--port", "1"])
            .await
            .is_err()
    );
    assert!(
        run(&["--environment", "test", "task", "nothing"])
            .await
            .is_err()
    );
    assert!(
        run(&["--environment", "test", "db", "reset"])
            .await
            .is_err()
    );
    assert!(
        run(&["--environment", "test", "db", "truncate"])
            .await
            .is_err()
    );
}

/// A ward with a bed in each state, a pathway past its breach, and a free slot, written straight to the
/// database: the pages render rows only when there are some.
async fn some_of_everything(db: &sqlx::PgPool) -> (Uuid, String) {
    let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
    let (facility, ward, room, schedule) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query("INSERT INTO facilities (id, name, code, address, active, created_at, updated_at) VALUES ($1, $2, $2, '{}'::jsonb, true, now(), now())")
        .bind(facility).bind(format!("F{tag}")).execute(db).await.unwrap();
    sqlx::query("INSERT INTO wards (id, facility_id, name, code, capacity, active, created_at, updated_at) VALUES ($1, $2, $3, $3, 3, true, now(), now())")
        .bind(ward).bind(facility).bind(format!("W{tag}")).execute(db).await.unwrap();
    sqlx::query("INSERT INTO rooms (id, ward_id, name, code, active, created_at, updated_at) VALUES ($1, $2, 'r', $3, true, now(), now())")
        .bind(room).bind(ward).bind(format!("R{tag}")).execute(db).await.unwrap();
    for status in ["available", "occupied", "cleaning"] {
        sqlx::query("INSERT INTO beds (id, room_id, name, code, status, created_at, updated_at) VALUES ($1, $2, 'b', $3, $4, now(), now())")
            .bind(Uuid::new_v4()).bind(room).bind(format!("B{status}{tag}")).bind(status).execute(db).await.unwrap();
    }
    let pathway = Uuid::new_v4();
    // The page reads the 500 oldest pathways, and a used database holds more, so this row starts before any other
    // test's. The weeks waited come from the clock events below (TST-11).
    sqlx::query("INSERT INTO rtt_pathways (id, person_id, target_service, breach_weeks, status, started_at, created_at, updated_at) VALUES ($1, $2, $3, 18, 'active', '1999-12-31', now(), now())")
        .bind(pathway).bind(Uuid::parse_str(SUCCEEDS).unwrap()).bind(format!("svc-{tag}")).execute(db).await.unwrap();
    for (kind, weeks_ago) in [("started", 30), ("paused", 20), ("resumed", 19)] {
        sqlx::query("INSERT INTO rtt_clock_events (id, pathway_id, kind, event_at, created_at) VALUES ($1, $2, $3, now() - make_interval(weeks => $4), now())")
            .bind(Uuid::new_v4()).bind(pathway).bind(kind).bind(weeks_ago).execute(db).await.unwrap();
    }
    sqlx::query("INSERT INTO schedules (id, owner_kind, owner_id, service_type, active, created_at, updated_at) VALUES ($1, 'practitioner', $2, $3, true, now(), now())")
        .bind(schedule).bind(Uuid::new_v4()).bind(format!("svc-{tag}")).execute(db).await.unwrap();
    sqlx::query("INSERT INTO slots (id, schedule_id, start_datetime, end_datetime, status, created_at, updated_at) VALUES ($1, $2, now() + interval '1 day', now() + interval '1 day 30 minutes', 'free', now(), now())")
        .bind(Uuid::new_v4()).bind(schedule).execute(db).await.unwrap();
    (ward, tag)
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn the_pages_render_the_rows_the_database_holds() {
    let url = peer().await;
    // SAFETY: serialized with the other tests that set it, and set before the service reads it.
    unsafe {
        std::env::set_var("PERSON_SERVICE_URL", &url);
        std::env::set_var("PAS_API_URL", &url);
    }
    request::<App, _, _>(|request, ctx| async move {
        let (ward, tag) = some_of_everything(&ctx.db).await;
        for path in [
            "/dashboard",
            "/dashboard/wards",
            "/dashboard/outbox",
            "/dashboard/audit",
            "/rtt",
            "/appointments/new",
            "/admissions/new",
            "/letters/new",
            &format!("/wards/{ward}"),
            &format!("/patients/{SUCCEEDS}"),
        ] {
            let response = request.get(path).await;
            response.assert_status_ok();
        }
        let wards = request.get("/dashboard/wards").await.text();
        assert!(wards.contains(&format!("W{tag}")), "{wards}");
        let rtt = request.get("/rtt").await.text();
        // Remove the early pathway before asserting, so that it never takes a place among another run's 500.
        for sql in [
            "DELETE FROM rtt_clock_events WHERE pathway_id IN (SELECT id FROM rtt_pathways WHERE target_service = $1)",
            "DELETE FROM rtt_pathways WHERE target_service = $1",
        ] {
            sqlx::query(sql).bind(format!("svc-{tag}")).execute(&ctx.db).await.unwrap();
        }
        assert!(rtt.contains(&format!("svc-{tag}")), "{rtt}");
    })
    .await;
}

/// FND-92: the slots offered are on the clinic's clock, and the page and the audit panel name it. A zone that is never
/// UTC, so that the test means the same in every season.
#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn the_booking_form_offers_times_on_the_clinics_clock() {
    let url = peer().await;
    let before = std::env::var("PAS_TIMEZONE").ok();
    // SAFETY: serialized with the other tests that set it, and set before the service reads it.
    unsafe {
        std::env::set_var("PERSON_SERVICE_URL", &url);
        std::env::set_var("PAS_API_URL", &url);
        std::env::set_var("PAS_TIMEZONE", "Asia/Kolkata");
    }
    request::<App, _, _>(|request, ctx| async move {
        let (_, tag) = some_of_everything(&ctx.db).await;
        let expected: String = sqlx::query_scalar(
            "SELECT to_char(l.start_datetime AT TIME ZONE 'Asia/Kolkata', 'YYYY-MM-DD HH24:MI') \
             FROM slots l JOIN schedules s ON s.id = l.schedule_id WHERE s.service_type = $1",
        )
        .bind(format!("svc-{tag}"))
        .fetch_one(&ctx.db)
        .await
        .unwrap();
        let page = request.get("/appointments/new").await.text();
        let offered = page
            .lines()
            .find(|line| line.contains(&format!("svc-{tag}")))
            .expect("the slot is offered");
        assert!(offered.contains(&expected), "{offered} is not {expected}");
        assert!(page.contains("Times are in Asia/Kolkata."));
        let audit = request.get("/dashboard/audit").await.text();
        assert!(audit.contains("When (Asia/Kolkata)") || audit.contains("No audit entries yet"));
    })
    .await;
    // SAFETY: restore.
    unsafe {
        match before {
            Some(zone) => std::env::set_var("PAS_TIMEZONE", zone),
            None => std::env::remove_var("PAS_TIMEZONE"),
        }
    }
}

/// FND-93: when person-service does not answer, every page that needs its list says so, and none says that there are
/// no patients, which invites staff to register someone again.
#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn a_patient_list_that_cannot_be_read_is_not_shown_as_no_patients() {
    // SAFETY: serialized with the other tests that set it. Nothing listens on port 1.
    unsafe { std::env::set_var("PERSON_SERVICE_URL", "http://127.0.0.1:1") };
    request::<App, _, _>(|request, ctx| async move {
        some_of_everything(&ctx.db).await;
        sqlx::query("INSERT INTO letter_templates (id, name, subject, body_tera, required_variables, active, created_at, updated_at) VALUES ($1, $2, 's', 'b', '[]'::jsonb, true, now(), now())")
            .bind(Uuid::new_v4()).bind(format!("t-{}", Uuid::new_v4())).execute(&ctx.db).await.unwrap();
        for path in ["/patients", "/admissions/new", "/appointments/new", "/letters/new"] {
            let response = request.get(path).await;
            response.assert_status_ok();
            let page = response.text();
            assert!(page.contains("The patient list cannot be read"), "{path}: {page}");
            assert!(!page.contains("No patients yet"), "{path}: {page}");
        }
    })
    .await;
}

/// TST-11: a list that stops short says so, with how many there are where the database knows.
#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn a_list_that_stops_short_says_so() {
    let url = peer().await;
    // SAFETY: serialized with the other tests that set it, and set before the service reads it.
    unsafe {
        std::env::set_var("PERSON_SERVICE_URL", &url);
        std::env::set_var("PAS_API_URL", &url);
    }
    request::<App, _, _>(|request, ctx| async move {
        let db = &ctx.db;
        let (ward, tag) = some_of_everything(db).await;
        // 501 more of each, whatever the database held.
        sqlx::query(
            "INSERT INTO beds (id, room_id, name, code, status, created_at, updated_at) \
             SELECT gen_random_uuid(), r.id, 'many', 'Z' || $2 || n, 'available', now(), now() \
             FROM rooms r, generate_series(1, 501) n WHERE r.ward_id = $1",
        )
        .bind(ward).bind(&tag).execute(db).await.unwrap();
        sqlx::query(
            "INSERT INTO rtt_pathways (id, person_id, target_service, breach_weeks, status, started_at, created_at, updated_at) \
             SELECT gen_random_uuid(), $1, $2, 18, 'active', '1999-12-30', now(), now() FROM generate_series(1, 501)",
        )
        .bind(Uuid::parse_str(SUCCEEDS).unwrap()).bind(format!("many-{tag}")).execute(db).await.unwrap();
        let count = async |sql: &'static str| sqlx::query_scalar::<_, i64>(sql).fetch_one(db).await.unwrap();
        let beds = count("SELECT count(*) FROM beds WHERE status = 'available'").await;
        let pathways = count("SELECT count(*) FROM rtt_pathways WHERE status <> 'stopped'").await;

        let admission = request.get("/admissions/new").await.text();
        let rtt = request.get("/rtt").await.text();
        let booking = request.get("/appointments/new").await.text();
        let letter = request.get("/letters/new").await.text();
        let patients = request.get("/patients").await.text();

        for sql in [
            "DELETE FROM rtt_clock_events WHERE pathway_id IN (SELECT id FROM rtt_pathways WHERE target_service IN ('svc-' || $1, 'many-' || $1))",
            "DELETE FROM rtt_pathways WHERE target_service IN ('svc-' || $1, 'many-' || $1)",
            "DELETE FROM beds WHERE name = 'many' AND code LIKE 'Z' || $1 || '%'",
        ] {
            sqlx::query(sql).bind(&tag).execute(db).await.unwrap();
        }

        let says = |page: &str, words: &str| assert!(page.contains(words), "not said: {words}");
        says(&admission, &format!("the first 500 of {beds} available beds"));
        says(&rtt, &format!("{pathways} active pathways"));
        says(&rtt, &format!("the 500 pathways that started first, of {pathways}"));
        // These 500 have no clock events, so none breaches: the page must not say that of all of them.
        says(&rtt, "none of those shown is breaching");
        assert!(!rtt.contains("all within threshold"));
        for page in [&admission, &booking, &letter] {
            says(page, "This list stops at 200 patients.");
        }
        says(&patients, "This list stops at 100 patients.");
    })
    .await;
}

#[tokio::test]
#[serial]
async fn person_api_handles_bare_arrays_status_errors_404_and_bearer_token() {
    use axum::{Router, http::StatusCode, routing::get};
    use patient_administration_system_frontend::services::person_api::{get_person, list_persons};

    let router = Router::new()
        .route(
            "/api/persons",
            get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer test-tok")
                );
                let id = Uuid::new_v4();
                axum::Json(serde_json::json!([{ "id": id, "active": true }]))
            }),
        )
        .route(
            "/api/persons/00000000-0000-0000-0000-000000000404",
            get(|| async { StatusCode::NOT_FOUND }),
        )
        .route(
            "/api/persons/00000000-0000-0000-0000-000000000500",
            get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route(
            "/api/persons/00000000-0000-0000-0000-000000000200",
            get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer test-tok")
                );
                axum::Json(serde_json::json!({
                    "id": "00000000-0000-0000-0000-000000000200",
                    "active": true
                }))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let prev_url = std::env::var("PERSON_SERVICE_URL").ok();
    let prev_tok = std::env::var("PERSON_SERVICE_TOKEN").ok();
    let prev_file = std::env::var("PERSON_SERVICE_TOKEN_FILE").ok();
    // SAFETY: serialized with #[serial]; restored before return.
    unsafe {
        std::env::set_var("PERSON_SERVICE_URL", format!("http://{addr}"));
        std::env::set_var("PERSON_SERVICE_TOKEN", "test-tok");
        std::env::remove_var("PERSON_SERVICE_TOKEN_FILE");
    }

    let listed = list_persons(10).await.unwrap();
    assert_eq!(listed.len(), 1);
    let found = get_person(Uuid::parse_str("00000000-0000-0000-0000-000000000200").unwrap())
        .await
        .unwrap();
    assert!(found.is_some());
    let missing = get_person(Uuid::parse_str("00000000-0000-0000-0000-000000000404").unwrap())
        .await
        .unwrap();
    assert!(missing.is_none());
    let err = get_person(Uuid::parse_str("00000000-0000-0000-0000-000000000500").unwrap()).await;
    assert!(err.is_err());

    // Also test 500 on list_persons via a second tiny listener.
    let err_router = Router::new().route(
        "/api/persons",
        get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
    );
    let l2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a2 = l2.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l2, err_router).await;
    });
    // SAFETY: serialized with #[serial].
    unsafe {
        std::env::set_var("PERSON_SERVICE_URL", format!("http://{a2}"));
    }
    assert!(list_persons(10).await.is_err());

    // SAFETY: restore env vars.
    unsafe {
        match prev_url {
            Some(v) => std::env::set_var("PERSON_SERVICE_URL", v),
            None => std::env::remove_var("PERSON_SERVICE_URL"),
        }
        match prev_tok {
            Some(v) => std::env::set_var("PERSON_SERVICE_TOKEN", v),
            None => std::env::remove_var("PERSON_SERVICE_TOKEN"),
        }
        match prev_file {
            Some(v) => std::env::set_var("PERSON_SERVICE_TOKEN_FILE", v),
            None => std::env::remove_var("PERSON_SERVICE_TOKEN_FILE"),
        }
    }
}

/// FND-96: when no connection could be made nothing was sent, so the page says that nothing was done, and does not offer
/// to ask again.
#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn a_form_says_nothing_was_done_only_when_the_pas_was_never_reached() {
    let persons = peer().await;
    let nobody = tokio::net::TcpListener::bind("127.0.0.1:0").await;
    let nobody = nobody.expect("a port").local_addr().expect("its address");
    // SAFETY: serialized with the other tests that set it, and set before the service reads it.
    unsafe {
        std::env::set_var("PERSON_SERVICE_URL", &persons);
        std::env::set_var("PAS_API_URL", format!("http://{nobody}"));
    }
    request::<App, _, _>(|request, _ctx| async move {
        for (path, extra) in [
            ("/admissions/new", ("bed_id", THING)),
            ("/appointments/new", ("slot_id", THING)),
            ("/letters/new", ("template_id", THING)),
        ] {
            let response = request
                .post(path)
                .add_header("cookie", "pas_csrf=the-token")
                .form(&[
                    ("person_id", SUCCEEDS),
                    extra,
                    ("channel", "post"),
                    ("form_key", THING),
                    ("csrf_token", "the-token"),
                ])
                .await;
            response.assert_status_ok();
            let body = response.text();
            assert!(body.contains("nothing was done"), "{path}: {body}");
            assert!(!body.contains("id=\"result-unknown\""), "{path}: {body}");
            assert!(!body.contains(&nobody.to_string()), "{path}: {body}");
        }
    })
    .await;
}
