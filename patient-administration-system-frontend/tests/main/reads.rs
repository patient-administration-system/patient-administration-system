//! Who looked, and what was asked twice (FND-94, FND-96, FND-98): the pages against a stand-in for the PAS API and
//! `person-service` that writes down what it is sent.
//!
//! `#[ignore]`d like the other database tests: run with `DB_URL=… cargo test -- --ignored`.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axa::{AppContext, Environment, Result};
use axa_test::prelude::*;
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use patient_administration_system_frontend::app::App as Service;
use serde_json::{Value, json};
use serial_test::serial;
use uuid::Uuid;

#[derive(Default)]
struct Pas {
    /// Each read it was told of, with whom it was for.
    reads: Mutex<Vec<(Value, String)>>,
    /// The PAS cannot write to its audit log.
    log_is_down: AtomicBool,
    /// The keys of the admissions made: one each, however often it is asked.
    admitted: Mutex<BTreeSet<String>>,
    /// The time each admission was asked for, or null.
    times: Mutex<Vec<Value>>,
    /// Admit, and lose the answer on its way back.
    answers_are_lost: AtomicBool,
}

impl Pas {
    fn told(&self) -> Vec<(Value, String)> {
        std::mem::take(&mut *self.reads.lock().unwrap())
    }
}

fn header(headers: &HeaderMap, name: &str) -> String {
    let value = headers.get(name).and_then(|v| v.to_str().ok());
    value.unwrap_or("(none)").to_string()
}

fn person(id: Uuid) -> Value {
    json!({
        "id": id, "active": true, "name": { "family": "Lovelace", "given": ["Ada", "Augusta"] },
        "additional_names": [{ "use_type": "usual", "family": "Lovelace", "given": ["Augusta"] }],
        "identifiers": [
            { "type": "NH", "value": "999 000 0018" },
            { "system": "MR", "value": "H-OLD", "use": "old" },
            { "type": "MRN", "value": "H-42" },
        ],
        "telecom": [
            { "system": "phone", "value": "01632 960000", "use": "old" },
            { "system": "phone", "value": "01632 960001" },
        ],
        "addresses": [
            { "line1": "1 Old Road", "city": "Leeds", "use_type": "old" },
            { "line1": "2 New Road", "city": "Leeds" },
        ],
    })
}

async fn record(State(pas): State<Arc<Pas>>, headers: HeaderMap, Json(b): Json<Value>) -> Response {
    if pas.log_is_down.load(Ordering::SeqCst) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let who = header(&headers, "x-on-behalf-of");
    pas.reads.lock().unwrap().push((b, who));
    Json(json!({ "success": true, "data": { "recorded": true } })).into_response()
}

async fn admit(State(pas): State<Arc<Pas>>, headers: HeaderMap, Json(b): Json<Value>) -> Response {
    let key = header(&headers, "idempotency-key");
    pas.admitted.lock().unwrap().insert(key);
    pas.times.lock().unwrap().push(b["admitted_at"].clone());
    if pas.answers_are_lost.swap(false, Ordering::SeqCst) {
        let broken = axum::body::Bytes::from_static(b"{\"success\":");
        return Response::builder()
            .header("content-length", "500")
            .body(Body::from(broken))
            .unwrap();
    }
    let id = Uuid::new_v4();
    let at = b.get("admitted_at").cloned();
    let at = at.unwrap_or(json!("2030-07-01T08:30:00Z"));
    Json(json!({ "success": true, "data": {
        "admission": { "id": id, "bed_id": b["bed_id"], "encounter_id": id, "admitted_at": at },
        "encounter": { "id": id, "person_id": b["person_id"] },
    }}))
    .into_response()
}

async fn stand_in() -> Arc<Pas> {
    let pas = Arc::new(Pas::default());
    let router = Router::new()
        .route(
            "/api/persons",
            get(|| async {
                let two = [person(Uuid::new_v4()), person(Uuid::new_v4())];
                Json(json!({ "success": true, "data": two }))
            }),
        )
        .route(
            "/api/persons/{id}",
            get(|Path(id): Path<Uuid>| async move {
                Json(json!({ "success": true, "data": person(id) }))
            }),
        )
        .route("/api/audit/reads", post(record))
        .route("/api/admissions", post(admit))
        .with_state(Arc::clone(&pas));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    // SAFETY: serialized with the other tests that set them, and set before the service reads them.
    unsafe {
        std::env::set_var("PERSON_SERVICE_URL", &url);
        std::env::set_var("PAS_API_URL", &url);
    }
    pas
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

/// A ward with one patient in it, a pathway of theirs that starts before any other test's, a free slot and a letter
/// template, so that every page has something to show.
async fn seed(db: &sqlx::PgPool, person: Uuid) -> (Uuid, Uuid) {
    let id: Vec<Uuid> = (0..11).map(|_| Uuid::new_v4()).collect();
    let tag = &id[0].simple().to_string()[..8];
    let [
        facility,
        ward,
        room,
        bed,
        free,
        encounter,
        assignment,
        pathway,
        event,
        schedule,
        slot,
    ] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(|i| id[i]);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO facilities (id,name,code,address,created_at,updated_at) VALUES ('{facility}','F','F{tag}','{{}}',now(),now());
         INSERT INTO wards (id,facility_id,name,code,capacity,created_at,updated_at) VALUES ('{ward}','{facility}','W','W{tag}',2,now(),now());
         INSERT INTO rooms (id,ward_id,name,code,created_at,updated_at) VALUES ('{room}','{ward}','R','R{tag}',now(),now());
         INSERT INTO beds (id,room_id,name,code,status,created_at,updated_at) VALUES ('{bed}','{room}','B1','0A{tag}','occupied',now(),now()), ('{free}','{room}','B2','0B{tag}','available',now(),now());
         INSERT INTO encounters (id,person_id,class,status,period_start,created_at,updated_at) VALUES ('{encounter}','{person}','inpatient','in_progress',now(),now(),now());
         INSERT INTO admissions (id,encounter_id,bed_id,admitted_at,created_at,updated_at) VALUES ('{encounter}','{encounter}','{bed}',now(),now(),now());
         INSERT INTO bed_assignments (id,admission_id,encounter_id,bed_id,assigned_at,created_at,updated_at) VALUES ('{assignment}','{encounter}','{encounter}','{bed}',now(),now(),now());
         INSERT INTO rtt_pathways (id,person_id,target_service,started_at,created_at,updated_at) VALUES ('{pathway}','{person}','fnd94','1999-12-31',now(),now());
         INSERT INTO rtt_clock_events (id,pathway_id,kind,event_at,created_at) VALUES ('{event}','{pathway}','started',now(),now());
         INSERT INTO schedules (id,owner_kind,owner_id,service_type,created_at,updated_at) VALUES ('{schedule}','practitioner','{person}','fnd94',now(),now());
         INSERT INTO slots (id,schedule_id,start_datetime,end_datetime,created_at,updated_at) VALUES ('{slot}','{schedule}',now() + interval '1 day',now() + interval '1 day 30 minutes',now(),now());
         INSERT INTO letter_templates (id,name,subject,body_tera,channels,created_at,updated_at) VALUES ('{schedule}','fnd94 {tag}','S','B','[\"print\"]',now(),now());"
    )))
    .execute(db)
    .await
    .expect("seed");
    (ward, pathway)
}

async fn forget(db: &sqlx::PgPool, pathway: Uuid) {
    for sql in [
        "DELETE FROM rtt_clock_events WHERE pathway_id = $1",
        "DELETE FROM rtt_pathways WHERE id = $1",
    ] {
        sqlx::query(sql).bind(pathway).execute(db).await.unwrap();
    }
}

/// FND-94: every page that shows a person tells the PAS first, naming who is signed in; and shows nobody when the PAS
/// cannot write it down.
#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn each_page_that_shows_a_person_records_who_looked() {
    let pas = stand_in().await;
    // SAFETY: serialized with the other tests; restored below.
    unsafe { std::env::set_var("PAS_DASHBOARD_USER_HEADER", "X-Forwarded-User") };
    let told = Arc::clone(&pas);
    request::<App, _, _>(|request, ctx| async move {
        let someone = Uuid::new_v4();
        let (ward, pathway) = seed(&ctx.db, someone).await;
        let ward = format!("/wards/{ward}");
        let patient = format!("/patients/{someone}");
        let pages: [(&str, &str, bool); 7] = [
            ("/patients", "/patients", false),
            (&patient, "/patients/{id}", true),
            (&ward, "/wards/{id}", true),
            ("/rtt", "/rtt", false),
            ("/admissions/new", "/admissions/new", false),
            ("/appointments/new", "/appointments/new", false),
            ("/letters/new", "/letters/new", false),
        ];
        for (path, page, about_one) in pages {
            let shown = request
                .get(path)
                .add_header("x-forwarded-user", "ada@example.test")
                .await;
            shown.assert_status_ok();
            assert!(shown.text().contains("Lovelace"), "{path} shows a person");
            let reads = told.told();
            assert_eq!(reads.len(), 1, "{path}: {reads:?}");
            let (body, who) = &reads[0];
            assert_eq!(who, "ada@example.test", "{path}");
            assert_eq!(body["page"], page);
            if about_one {
                assert_eq!(body["person_id"], json!(someone), "{path}");
            } else if page != "/rtt" {
                assert_eq!(body["returned"], 2, "{path}");
            }
        }

        // Nothing is shown that is not recorded, and nobody unnamed gets in.
        told.log_is_down.store(true, Ordering::SeqCst);
        for (path, ..) in pages {
            let refused = request
                .get(path)
                .add_header("x-forwarded-user", "ada@example.test")
                .await;
            assert!(!refused.text().contains("Lovelace"), "{path}");
        }
        told.log_is_down.store(false, Ordering::SeqCst);
        for (path, ..) in pages {
            request.get(path).await.assert_status_forbidden();
        }
        assert!(told.told().is_empty());
        request.get("/_health/live").await.assert_status_ok();
        forget(&ctx.db, pathway).await;
    })
    .await;
    // SAFETY: as above.
    unsafe { std::env::remove_var("PAS_DASHBOARD_USER_HEADER") };

    // With no sign-in in front, the log says that nobody was named.
    request::<App, _, _>(|request, _ctx| async move {
        request.get("/patients").await.assert_status_ok();
    })
    .await;
    assert_eq!(pas.told()[0].1, "operator pages (person not named)");
}

/// The value of the hidden field `name` in the first form of `page` after `from`.
fn field(page: &str, from: &str, name: &str) -> String {
    let rest = &page[page.find(from).expect(from)..];
    let marker = format!("name=\"{name}\" value=\"");
    let rest = &rest[rest.find(&marker).expect(name) + marker.len()..];
    rest[..rest.find('"').unwrap()].to_string()
}

/// FND-96: the PAS admits the patient and its answer is lost. The page says that it does not know, and the second press
/// admits nobody again.
#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn asking_again_after_a_lost_answer_does_nothing_twice() {
    let pas = stand_in().await;
    let made = Arc::clone(&pas);
    request::<App, _, _>(|request, _ctx| async move {
        let (someone, bed, key) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let press = async |form_key: String, bed: Uuid| {
            let page = request
                .post("/admissions/new")
                .add_header("cookie", "pas_csrf=the-token")
                .form(&[
                    ("person_id", someone.to_string()),
                    ("bed_id", bed.to_string()),
                    ("form_key", form_key),
                    ("csrf_token", "the-token".to_string()),
                ])
                .await;
            page.assert_status_ok();
            page.text()
        };
        made.answers_are_lost.store(true, Ordering::SeqCst);
        let unknown = press(key.to_string(), bed).await;
        assert!(
            unknown.contains("We do not know whether this was done"),
            "{unknown}"
        );
        assert!(!unknown.contains("could not be reached"), "{unknown}");
        let offered = |name| field(&unknown, "result-unknown", name);
        assert_eq!(offered("form_key"), key.to_string());
        assert_eq!(offered("person_id"), someone.to_string());
        assert_eq!(offered("bed_id"), bed.to_string());

        let known = press(offered("form_key"), bed).await;
        assert!(known.contains("<strong>Admitted</strong>"), "{known}");
        assert_eq!(made.admitted.lock().unwrap().len(), 1, "one admission");

        // Another bed is another request, even from the same page.
        press(key.to_string(), Uuid::new_v4()).await;
        assert_eq!(made.admitted.lock().unwrap().len(), 2);
    })
    .await;
}

/// FND-131, FR-282: a late admission is entered at its own time, on the clinic's clock. A zone that is never UTC.
#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn a_late_admission_is_entered_with_its_own_time() {
    let pas = stand_in().await;
    let before = std::env::var("PAS_TIMEZONE").ok();
    // SAFETY: serialized with the other tests that set it, and set before the service reads it.
    unsafe { std::env::set_var("PAS_TIMEZONE", "Asia/Kolkata") };
    let made = Arc::clone(&pas);
    request::<App, _, _>(|request, _ctx| async move {
        let key = Uuid::new_v4().to_string();
        let press = async |at: &str| {
            let page = request
                .post("/admissions/new")
                .add_header("cookie", "pas_csrf=the-token")
                .form(&[
                    ("person_id", Uuid::nil().to_string()),
                    ("bed_id", Uuid::nil().to_string()),
                    ("admitted_at", at.to_string()),
                    ("form_key", key.clone()),
                    ("csrf_token", "the-token".to_string()),
                ])
                .await;
            page.assert_status_ok();
            page.text()
        };
        // Not a time: nothing is sent.
        let page = press("last night").await;
        assert!(page.contains("Nothing was done"), "{page}");
        assert!(made.admitted.lock().unwrap().is_empty());

        // The answer is lost, and the time is kept for asking again.
        made.answers_are_lost.store(true, Ordering::SeqCst);
        let unknown = press("2026-12-24T22:10").await;
        let kept = field(&unknown, "result-unknown", "admitted_at");
        assert_eq!(kept, "2026-12-24T22:10");
        let page = press(&kept).await;
        assert!(
            page.contains("</strong> at 2026-12-24 22:10:00 (Asia/Kolkata)"),
            "{page}"
        );
        assert_eq!(made.admitted.lock().unwrap().len(), 1, "one admission");
        assert_eq!(made.times.lock().unwrap()[1], "2026-12-24T16:40:00Z");

        // With no time none is sent: the PAS says when now is (NFR-42).
        for (n, now) in ["", "Now"].into_iter().enumerate() {
            press(now).await;
            assert_eq!(made.times.lock().unwrap()[2 + n], Value::Null);
        }
        let form = request.get("/admissions/new").await.text();
        let offers = |page: &str| page.contains("name=\"admitted_at\"");
        // The form is there when there is a bed to admit to.
        assert_eq!(offers(&form), form.contains("name=\"bed_id\""), "{form}");

        // With no zone no time is taken, and now still is (NFR-41).
        // SAFETY: as above.
        unsafe { std::env::remove_var("PAS_TIMEZONE") };
        assert!(!offers(&request.get("/admissions/new").await.text()));
        let page = press("2026-12-24T22:10").await;
        assert!(page.contains("no time zone is set"), "{page}");
        assert_eq!(made.times.lock().unwrap().len(), 4, "nothing was sent");
        press("").await;
        assert_eq!(made.times.lock().unwrap()[4], Value::Null);
    })
    .await;
    // SAFETY: as above.
    unsafe {
        match before {
            Some(zone) => std::env::set_var("PAS_TIMEZONE", zone),
            None => std::env::remove_var("PAS_TIMEZONE"),
        }
    }
}

/// FR-283: staff see every given name, and which one to call the person by.
#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn a_person_who_goes_by_their_middle_name_is_shown_so() {
    stand_in().await;
    request::<App, _, _>(|request, _ctx| async move {
        let page = request
            .get(&format!("/patients/{}", Uuid::new_v4()))
            .await
            .text();
        assert!(page.contains("Ada Augusta Lovelace"), "{page}");
        for row in ["Goes by", "Middle name(s)"] {
            let shown = &page[page.find(row).expect(row)..];
            assert!(
                shown[..shown.find("</tr>").unwrap()].contains("Augusta"),
                "{row}: {page}"
            );
        }
        let list = request.get("/patients").await.text();
        assert!(list.contains("Ada Augusta (goes by Augusta)"), "{list}");
    })
    .await;
}

/// FND-98: the hospital's number is the one the record says is, and nothing marked old is shown.
#[tokio::test]
#[ignore = "requires PostgreSQL (DB_URL); run with `cargo test -- --ignored`"]
#[serial]
async fn a_patients_numbers_are_named_as_the_record_names_them() {
    stand_in().await;
    request::<App, _, _>(|request, _ctx| async move {
        let page = request
            .get(&format!("/patients/{}", Uuid::new_v4()))
            .await
            .text();
        let mrn = &page[page.find(">MRN<").unwrap()..];
        assert!(mrn[..mrn.find("</tr>").unwrap()].contains("H-42"), "{page}");
        let other = &page[page.find("Identifier (NH)").expect("named by its kind")..];
        assert!(
            other[..other.find("</tr>").unwrap()].contains("999 000 0018"),
            "{page}"
        );
        for now in ["01632 960001", "2 New Road, Leeds"] {
            assert!(page.contains(now), "{now}: {page}");
        }
        for old in ["H-OLD", "01632 960000", "1 Old Road"] {
            assert!(!page.contains(old), "{old}: {page}");
        }
    })
    .await;
}
