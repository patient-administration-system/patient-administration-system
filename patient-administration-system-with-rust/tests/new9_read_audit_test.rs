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
