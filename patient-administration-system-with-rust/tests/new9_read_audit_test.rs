//! NEW-9: reads of a patient's records are audited, and the audit trail exports as BALP-shaped FHIR R4
//! `AuditEvent`s. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::router;
use patient_administration_system::audit_export::violations;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use tower::ServiceExt;
use uuid::Uuid;

async fn call(app: &axum::Router, req: Request<Body>) -> (StatusCode, String, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let ctype = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    (
        status,
        ctype,
        to_bytes(res.into_body(), 8 << 20).await.unwrap().to_vec(),
    )
}

async fn read_rows(
    db: &patient_administration_system::db::sql::Pool,
    patient: Uuid,
) -> Vec<serde_json::Value> {
    db.all(Stmt::new(
        "SELECT user_id, context FROM audit_log \
         WHERE entity_type = 'patient' AND entity_id = $1 AND action = 'read'",
        [patient.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|r| {
        serde_json::json!({
            "user": r.col::<Option<String>>("user_id").unwrap(),
            "context": r.col::<Option<serde_json::Value>>("context").unwrap(),
        })
    })
    .collect()
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn reading_a_patients_appointments_writes_one_read_event_and_it_exports_as_balp() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let patient = Uuid::new_v4();

    let (status, _, _) = call(
        &app,
        Request::get(format!(
            "/api/patients/{patient}/appointments?secret=a-name"
        ))
        .header("x-user-id", "dr-evans")
        .header("x-user-ip", "10.0.0.7")
        .header("x-user-agent", "pas-ui/1")
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let rows = read_rows(&state.db, patient).await;
    assert_eq!(rows.len(), 1, "one read, one event");
    assert_eq!(rows[0]["user"], "dr-evans");
    assert_eq!(
        rows[0]["context"]["route"], "/api/patients/{id}/appointments",
        "the route, not the query string"
    );

    // A failed read and a write by the same route write no read event.
    let other = Uuid::new_v4();
    let (status, _, _) = call(
        &app,
        Request::get(format!("/api/patients/{other}/no-such-route"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(!status.is_success());
    assert!(read_rows(&state.db, other).await.is_empty());

    // The export: a FHIR R4 Bundle of AuditEvent, with the read as a Patient read event.
    let (status, ctype, body) = call(
        &app,
        Request::get(format!(
            "/api/audit/balp?entity_type=patient&entity_id={patient}"
        ))
        .header("x-user-id", "auditor")
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(ctype.starts_with("application/fhir+json"), "{ctype}");
    assert!(ctype.contains("fhirVersion=4.0"), "{ctype}");
    let bundle: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(bundle["resourceType"], "Bundle");
    assert_eq!(bundle["total"], 1);
    let event = &bundle["entry"][0]["resource"];
    assert_eq!(event["resourceType"], "AuditEvent");
    assert_eq!(event["action"], "R");
    assert_eq!(event["agent"][2]["who"]["identifier"]["value"], "dr-evans");
    assert_eq!(
        event["entity"][1]["what"]["reference"],
        format!("Patient/{patient}")
    );
    // Everything the profile asks for is present except, where HOSTNAME is unset, the server's address;
    // with it the event names the profile.
    let v = violations(event);
    if std::env::var("HOSTNAME").is_ok_and(|h| !h.trim().is_empty()) {
        assert!(v.is_empty(), "{v:?}");
        assert!(
            event["meta"]["profile"][0]
                .as_str()
                .unwrap()
                .ends_with("PatientRead")
        );
    } else {
        assert!(
            v.iter().all(|s| s.contains("server agent network")),
            "{v:?}"
        );
        assert!(event["meta"].is_null());
    }

    // The export is itself audited.
    let n: i64 = state
        .db
        .one(Stmt::text("SELECT count(*) AS n FROM audit_log WHERE entity_type = 'audit_export' AND user_id = 'auditor'"
                .to_string(),
        ))
        .await
        .unwrap()
        .unwrap()
        .col("n")
        .unwrap();
    assert!(n >= 1);

    // A backwards or over-long window is refused.
    let (status, _, _) = call(
        &app,
        Request::get("/api/audit/balp?from=2026-10-02T00:00:00Z&to=2026-10-01T00:00:00Z")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(
        &app,
        Request::get("/api/audit/balp?from=2026-01-01T00:00:00Z&to=2026-10-01T00:00:00Z")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// OFH-2: a batch read writes one `patient_search` row naming the route and the parameter names, and
/// never the values (the ids a caller asked about).
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_batch_read_is_audited_by_parameter_names_and_not_by_values() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let asked = Uuid::new_v4();
    let user = format!("auditor-{}", Uuid::new_v4());

    let (status, _, _) = call(
        &app,
        Request::get(format!(
            "/api/reasonable-adjustments/for-appointments?ids={asked}"
        ))
        .header("x-user-id", &user)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let rows = state
        .db
        .all(Stmt::new(
            "SELECT context::text AS c FROM audit_log \
             WHERE entity_type = 'patient_search' AND action = 'read' AND user_id = $1",
            [user.clone().into()],
        ))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "one batch read, one event");
    let context: String = rows[0].col("c").unwrap();
    assert!(context.contains("/api/reasonable-adjustments/for-appointments"));
    assert!(context.contains("\"ids\""), "the parameter name: {context}");
    assert!(
        !context.contains(&asked.to_string()),
        "never the value: {context}"
    );
    assert!(context.contains("\"returned\""), "with a count: {context}");
}

async fn search_rows(
    db: &patient_administration_system::db::sql::Pool,
    user: &str,
) -> Vec<serde_json::Value> {
    db.all(Stmt::new(
        "SELECT context::text AS c FROM audit_log \
         WHERE entity_type = 'patient_search' AND action = 'read' AND user_id = $1",
        [user.to_string().into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|r| serde_json::from_str(&r.col::<String>("c").unwrap()).unwrap())
    .collect()
}

/// OFH-2: any list whose rows name people writes one `patient_search` row with the route, the parameter
/// names and how many came back; an empty list, or a list that names nobody, writes none.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_list_of_people_is_audited_with_its_count_and_a_list_of_nobody_is_not() {
    use patient_administration_system::db::repositories::audit::UserContext;
    use patient_administration_system::referrals::NewReferral;
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let service = format!("svc-{}", Uuid::new_v4());
    let person = Uuid::new_v4();
    for _ in 0..2 {
        state
            .referrals
            .create(
                NewReferral {
                    person_id: person,
                    source: "gp".into(),
                    external_ref: None,
                    target_service: service.clone(),
                    reason: None,
                    referring_worker_id: None,
                    received_at: None,
                },
                &UserContext::system(),
            )
            .await
            .unwrap();
    }
    let get = |uri: String, user: &str| {
        Request::get(uri)
            .header("x-user-id", user)
            .body(Body::empty())
            .unwrap()
    };

    let user = format!("auditor-{}", Uuid::new_v4());
    let (status, _, _) = call(
        &app,
        get(format!("/api/referrals?service={service}&limit=1"), &user),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rows = search_rows(&state.db, &user).await;
    assert_eq!(rows.len(), 1, "one list, one event: {rows:?}");
    assert_eq!(rows[0]["route"], "/api/referrals");
    assert_eq!(rows[0]["returned"], 1);
    assert_eq!(
        rows[0]["query_params"],
        serde_json::json!(["limit", "service"])
    );
    let text = rows[0].to_string();
    assert!(
        !text.contains(&service) && !text.contains(&person.to_string()),
        "never the values: {text}"
    );

    let nobody = format!("auditor-{}", Uuid::new_v4());
    let (status, _, _) = call(
        &app,
        get(
            format!("/api/referrals?service=none-{}", Uuid::new_v4()),
            &nobody,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&app, get("/api/experiments?limit=5".into(), &nobody)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        search_rows(&state.db, &nobody).await.is_empty(),
        "an empty list and a list of no one name nobody"
    );
}

/// OFH-2 for FHIR: reading one resource about a patient is a read of that patient, in R5 and R4; a search that
/// returns people is one `patient_search` row with its count; an empty search and a missing resource write none.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn fhir_reads_and_searches_are_audited_by_the_patients_they_name() {
    use patient_administration_system::api::fhir::fhir_router;
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = fhir_router(state.clone());
    let (encounter, patient) = (Uuid::new_v4(), Uuid::new_v4());
    // A day of its own in the past, so no other test's rows are in the window.
    let day = i64::try_from(Uuid::new_v4().as_u128() % 10_000).unwrap();
    let since = jiff::Timestamp::from_second(946_684_800).unwrap()
        + jiff::SignedDuration::from_hours(day * 24);
    let until = since + jiff::SignedDuration::from_hours(24);
    state
        .db
        .run(Stmt::new(
            "INSERT INTO encounters (id, person_id, class, status, period_start, created_at, updated_at) \
             VALUES ($1, $2, 'emergency', 'arrived', $3, $3, $3)",
            [encounter.into(), patient.into(), since.into()],
        ))
        .await
        .unwrap();
    let get = |uri: String, user: &str| {
        Request::get(uri)
            .header("x-user-id", user)
            .body(Body::empty())
            .unwrap()
    };

    let reader = format!("auditor-{}", Uuid::new_v4());
    for prefix in ["/fhir", "/fhir/r4"] {
        let (status, _, body) = call(
            &app,
            get(format!("{prefix}/Encounter/{encounter}"), &reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            String::from_utf8_lossy(&body).contains(&patient.to_string()),
            "the body is still whole"
        );
    }
    let mut routes: Vec<String> = read_rows(&state.db, patient)
        .await
        .iter()
        .map(|r| {
            assert_eq!(r["user"], reader);
            r["context"]["route"].as_str().unwrap().to_string()
        })
        .collect();
    routes.sort();
    assert_eq!(
        routes,
        ["/fhir/Encounter/{id}", "/fhir/r4/Encounter/{id}"],
        "one read each, with no id in the route"
    );
    assert!(search_rows(&state.db, &reader).await.is_empty());

    let searcher = format!("auditor-{}", Uuid::new_v4());
    let window = format!("_lastUpdated=ge{since}&_lastUpdated=lt{until}");
    let (status, _, _) = call(&app, get(format!("/fhir/Encounter?{window}"), &searcher)).await;
    assert_eq!(status, StatusCode::OK);
    let rows = search_rows(&state.db, &searcher).await;
    assert_eq!(rows.len(), 1, "one search, one event: {rows:?}");
    assert_eq!(rows[0]["route"], "/fhir/Encounter");
    assert_eq!(rows[0]["query_params"], serde_json::json!(["_lastUpdated"]));
    assert!(rows[0]["returned"].as_i64().unwrap() >= 1);
    assert!(
        !rows[0].to_string().contains(&patient.to_string()),
        "never the patients"
    );

    let nobody = format!("auditor-{}", Uuid::new_v4());
    let (status, _, _) = call(
        &app,
        get(
            "/fhir/Encounter?_lastUpdated=ge1990-01-01T00:00:00Z&_lastUpdated=lt1990-01-02T00:00:00Z"
                .into(),
            &nobody,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(
        &app,
        get(format!("/fhir/Encounter/{}", Uuid::new_v4()), &nobody),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(search_rows(&state.db, &nobody).await.is_empty());
}

/// FND-14: an id can be written in ways the handler understands and a reader of the raw path does not. Every route that
/// names a patient is recorded, however the id is written.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_read_is_recorded_however_the_id_in_the_path_is_written() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let routes = [
        "appointments",
        "channel-optouts",
        "message-kind-refusals",
        "consents",
        "encounters",
        "coverages",
        "letters",
        "contact-log",
        "waits",
        "proxies",
        "reasonable-adjustments",
        "appointment-series",
    ];
    for route in routes {
        let patient = Uuid::new_v4();
        let id = patient.to_string();
        // The first character percent-encoded, and the forms a UUID parser takes.
        let encoded = format!("%{:02x}{}", id.as_bytes()[0], &id[1..]);
        let forms = [
            id.clone(),
            encoded,
            patient.simple().to_string(),
            format!("urn:uuid:{id}"),
            format!("%7B{id}%7D"),
        ];
        let mut read = 0;
        for form in &forms {
            let req = Request::get(format!("/api/patients/{form}/{route}"))
                .header("x-user-id", "dr-evans")
                .body(Body::empty())
                .unwrap();
            let (status, _, _) = call(&app, req).await;
            assert!(status.is_success(), "{route} {form}: {status}");
            read += 1;
            let rows = read_rows(&state.db, patient).await;
            assert_eq!(rows.len(), read, "{route}: {form}");
            for row in rows {
                assert_eq!(
                    row["context"]["route"],
                    format!("/api/patients/{{id}}/{route}")
                );
            }
        }
    }
}

/// A write says what it did in its own row, so an answer to it that names a patient is not a read of them. Asking only
/// whether a record is there (`HEAD`) is recorded as reading it is.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_write_is_not_a_read_and_a_head_is() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let (user, person) = (format!("clerk-{}", Uuid::new_v4()), Uuid::new_v4());
    let ask = |method: &str, uri: String, body: Option<serde_json::Value>| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("x-user-id", &user)
            .header("content-type", "application/json")
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap()
    };
    let reads = async || -> i64 {
        state
            .db
            .one(Stmt::new(
                "SELECT count(*) AS n FROM audit_log WHERE user_id = $1 AND action = 'read'",
                [user.clone().into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .col("n")
            .unwrap()
    };
    let new =
        serde_json::json!({ "person_id": person, "source": "gp", "target_service": "dermatology" });
    let (status, _, body) = call(&app, ask("POST", "/api/referrals".into(), Some(new))).await;
    let said = String::from_utf8_lossy(&body).to_string();
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(said.contains(&person.to_string()), "it names the patient");
    assert_eq!(reads().await, 0, "a write is not a read");

    let made: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = made["data"]["referral"]["id"].as_str().unwrap();
    for (method, so_far) in [("HEAD", 1), ("GET", 2)] {
        let (status, _, _) = call(&app, ask(method, format!("/api/referrals/{id}"), None)).await;
        assert_eq!(status, StatusCode::OK, "{method}");
        assert_eq!(reads().await, so_far, "{method}");
        assert_eq!(read_rows(&state.db, person).await.len() as i64, so_far);
    }
}

/// FND-31: a list whose people are one level down, or that does not use the list helper, is recorded too.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn people_inside_an_answer_are_audited_too() {
    use patient_administration_system::db::repositories::audit::UserContext;
    use patient_administration_system::standby::StandbyInput;
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let ctx = UserContext::system();
    let person = Uuid::new_v4();
    let service = format!("svc-{}", Uuid::new_v4());
    let schedule = common::new_schedule_for(&state.db, &service).await.id;
    let slot = common::free_slot(&state.db, schedule, 5).await;
    state
        .scheduling
        .book_slot(slot.id, person, &ctx)
        .await
        .unwrap();
    state
        .standby
        .add(
            StandbyInput {
                person_id: person,
                service_type: service.clone(),
                short_notice_ok: true,
                language: None,
                needs_transport: false,
                phone_only: false,
            },
            &ctx,
        )
        .await
        .unwrap();
    for (uri, route) in [
        (
            format!("/api/slots/{}/attendees", slot.id),
            "/api/slots/{id}/attendees",
        ),
        (format!("/api/standby?service={service}"), "/api/standby"),
    ] {
        let user = format!("auditor-{}", Uuid::new_v4());
        let req = Request::get(&uri)
            .header("x-user-id", &user)
            .body(Body::empty())
            .unwrap();
        let (status, _, body) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(String::from_utf8_lossy(&body).contains(&person.to_string()));
        let rows = search_rows(&state.db, &user).await;
        assert_eq!(rows.len(), 1, "{uri}: {rows:?}");
        assert_eq!(rows[0]["route"], route);
        assert!(rows[0]["returned"].as_u64().unwrap() >= 1);
    }
}

/// FND-180: the export gave its own length as the total, and no way to the rest.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_audit_export_gives_the_true_total_and_a_way_to_the_rest() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let id = Uuid::new_v4();
    // Three at the same instant, so the order between them is by id.
    state
        .db
        .run(Stmt::new(
            "INSERT INTO audit_log (id, entity_type, entity_id, action, at) \
             SELECT gen_random_uuid(), 'bed & bay', $1, 'read', now() - make_interval(secs => greatest(n, 3)) \
             FROM generate_series(1, 5) n",
            [id.into()],
        ))
        .await
        .unwrap();
    let get = async |uri: &str| {
        let req = Request::get(uri).body(Body::empty()).unwrap();
        let (status, _, body) = call(&app, req).await;
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        (status, body)
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut next = Some(format!(
        "/api/audit/balp?entity_type=bed%20%26%20bay&entity_id={id}&limit=2"
    ));
    let mut pages = 0;
    while let Some(uri) = next {
        let (status, page) = get(&uri).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["total"], 5, "{page}");
        for e in page["entry"].as_array().unwrap() {
            assert!(seen.insert(e["resource"]["id"].to_string()), "twice: {e}");
        }
        next = page["link"][0]["url"].as_str().map(String::from);
        pages += 1;
    }
    assert_eq!((pages, seen.len()), (3, 5));
    let (status, _) = get("/api/audit/balp?after=made-up").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
