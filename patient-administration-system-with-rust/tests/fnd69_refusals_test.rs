//! FND-69: what a caller is told when a request is wrong, and what a sender is told when person-service is away. Every
//! case here is one a person or a neighbouring system can cause. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    routing::get,
};
use jiff::{SignedDuration, Timestamp};
use patient_administration_system::api::rest::read_audit::read_audit_middleware;
use patient_administration_system::api::rest::router;
use patient_administration_system::communication::reminders::ReminderService;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::proxy::{NewAuthority, ProxyService};
use patient_administration_system::upstream::HttpPersonClient;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

/// The status and the text of the answer to `method path`, asked by `who`.
async fn ask(
    app: &Router,
    (method, path): (&str, &str),
    who: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, String) {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(who) = who {
        request = request.header("x-user-id", who);
    }
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let answer = app.clone().oneshot(request.body(body).unwrap()).await;
    let answer = answer.unwrap();
    let status = answer.status();
    let bytes = to_bytes(answer.into_body(), 1 << 20).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_request_that_is_wrong_is_refused_and_told_why() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let id = Uuid::new_v4();
    let since = "updated_since=2026-01-01T00:00:00Z";
    let sam = Some("Sam");
    let mut wrong = Vec::new();
    let (bad, bad_page) = (StatusCode::BAD_REQUEST, StatusCode::UNPROCESSABLE_ENTITY);
    for (call, who, body, status, said) in [
        // A page that no list gave out, or of an impossible size.
        (
            ("GET", "/api/absences?cursor=x".to_string()),
            sam,
            None,
            bad_page,
            "cursor",
        ),
        (
            ("GET", format!("/api/waitlist?{since}&cursor=x")),
            sam,
            None,
            bad_page,
            "cursor",
        ),
        (
            ("GET", format!("/api/rtt?{since}&cursor=x")),
            sam,
            None,
            bad_page,
            "cursor",
        ),
        (
            ("GET", format!("/api/work-views/{id}/items?cursor=x")),
            sam,
            None,
            bad_page,
            "cursor",
        ),
        (
            ("GET", format!("/api/patients/{id}/disclosures?limit=0")),
            sam,
            None,
            bad,
            "limit",
        ),
        // A word that is not one of the choices.
        (
            ("GET", "/api/work-items?kind=x".to_string()),
            sam,
            None,
            bad,
            "must be one of",
        ),
        (
            ("POST", format!("/api/work-items/{id}/phone-outcome")),
            sam,
            Some(r#"{"outcome":"x"}"#),
            bad,
            "must be one of",
        ),
        (
            ("POST", format!("/api/patients/{id}/message-kind-refusals")),
            sam,
            Some(r#"{"kind":"x"}"#),
            bad,
            "must be one of",
        ),
        (
            (
                "DELETE",
                format!("/api/patients/{id}/message-kind-refusals/x"),
            ),
            sam,
            None,
            bad,
            "kind",
        ),
        // Nobody is named where the record must say who.
        (
            ("POST", "/api/work-views".to_string()),
            None,
            Some(r#"{"name":"Mine"}"#),
            bad,
            "signed-in",
        ),
        // Something that is not there, or that was not read first.
        (
            ("POST", format!("/api/inbound-texts/{id}/handled")),
            sam,
            None,
            StatusCode::NOT_FOUND,
            "inbound text",
        ),
        (
            ("POST", format!("/api/appointments/{id}/rebook")),
            sam,
            Some(
                r#"{"offer_id":"00000000-0000-0000-0000-000000000001","slot_id":"00000000-0000-0000-0000-000000000002"}"#,
            ),
            StatusCode::PRECONDITION_REQUIRED,
            "If-Match",
        ),
    ] {
        let (got, text) = ask(&app, (call.0, &call.1), who, body).await;
        if got != status || !text.contains(said) {
            wrong.push(format!("{call:?}: {got}: {text}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// HUB-1, NFR-33: the sender is told to send again, nothing is half done, and no address of the neighbour is shown.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn when_person_service_is_away_nobody_is_admitted_or_moved_and_no_part_record_is_given_out() {
    // A port that was free a moment ago: nobody answers there.
    let nobody = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = nobody.local_addr().unwrap();
    drop(nobody);
    let away =
        HttpPersonClient::new(format!("http://{address}"), Duration::from_secs(2), None).unwrap();
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(away));
    let db = state.db.clone();
    let app = router(state);

    let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
    let (facility, ward, room, bed) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    for stmt in [
        Stmt::new(
            "INSERT INTO facilities (id, name, code, address, active, created_at, updated_at) \
             VALUES ($1,$2,$2,'{}'::jsonb,true,now(),now())",
            [facility.into(), format!("F{tag}").into()],
        ),
        Stmt::new(
            "INSERT INTO wards (id, facility_id, name, code, capacity, active, created_at, updated_at) \
             VALUES ($1,$2,$3,$3,2,true,now(),now())",
            [ward.into(), facility.into(), format!("W{tag}").into()],
        ),
        Stmt::new(
            "INSERT INTO rooms (id, ward_id, name, code, active, created_at, updated_at) \
             VALUES ($1,$2,$3,$3,true,now(),now())",
            [room.into(), ward.into(), format!("R{tag}").into()],
        ),
        Stmt::new(
            "INSERT INTO beds (id, room_id, name, code, created_at, updated_at) VALUES ($1,$2,$3,$3,now(),now())",
            [bed.into(), room.into(), format!("B{tag}").into()],
        ),
    ] {
        db.run(stmt).await.unwrap();
    }
    for (path, event) in [("admit", "A01"), ("transfer", "A02")] {
        let message = format!(
            "MSH|^~\\&|EPR|HOSP|PAS|HOSP|20261116120000||ADT^{event}|{tag}{event}|P|2.5\r\
             PID|1||MRN{tag}^^^HOSP^MR||Lovelace^Ada||19900115|F\r\
             PV1|1|I|W{tag}^R{tag}^B{tag}^F{tag}\r"
        );
        let request = Request::post(format!("/api/hl7/v2/{path}")).body(Body::from(message));
        let answer = app.clone().oneshot(request.unwrap()).await.unwrap();
        let ack = to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        let ack = String::from_utf8(ack.to_vec()).unwrap();
        assert!(ack.contains("MSA|AE|"), "{event}: {ack}");
        assert!(!ack.contains(&address.to_string()), "{event}: {ack}");
    }
    let free = "SELECT count(*) AS n FROM beds WHERE id = $1 AND status = 'available'";
    let free = db.count(Stmt::new(free, [bed.into()])).await.unwrap();
    assert_eq!(free, 1);

    let export = format!("/api/patients/{}/subject-access", Uuid::new_v4());
    let (status, text) = ask(&app, ("GET", &export), Some("ig-officer"), None).await;
    assert!(status.is_server_error(), "{status}: {text}");
    assert!(!text.contains("tables"), "{text}");
    assert!(!text.contains(&address.to_string()), "{text}");
}

/// NEW-7, FR-19, FR-271: refusals that come after something else was in order: a proxy who may read, a message kind that
/// exists, and a message longer than any that is real.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn being_allowed_does_not_make_a_wrong_request_right() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let (patient, proxy) = (Uuid::new_v4(), Uuid::new_v4());
    let now = Timestamp::now();
    let authority = NewAuthority {
        proxy_person_id: proxy,
        relationship: "daughter",
        basis: "patient_consent",
        scopes: &["receive".to_string()],
        expires_at: now + SignedDuration::from_hours(24),
        recorded_by: "Receptionist",
    };
    ProxyService::new(state.db.clone())
        .grant(patient, &authority, now, &UserContext::system())
        .await
        .unwrap();
    ReminderService::new(state.db.clone(), state.communication.clone())
        .ensure_default_templates()
        .await
        .unwrap();
    let app = router(state);

    let theirs = format!("/api/proxy/patients/{patient}/appointments?proxy_person_id={proxy}");
    let (status, text) = ask(&app, ("GET", &theirs), None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = ask(&app, ("GET", &format!("{theirs}&cursor=x")), None, None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");

    let kind = "/api/letter-templates/kinds/appointment_reminder";
    let (status, text) = ask(&app, ("PUT", kind), None, Some(r#"{"kind":null}"#)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(text.contains("signed-in"), "{text}");

    let endless = Request::post("/api/hl7/v2/admit").body(Body::from(vec![b'x'; 3 << 20]));
    let answer = app.oneshot(endless.unwrap()).await.unwrap();
    assert_eq!(answer.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

/// FR-190, OFH-2: a read that cannot be written down, because it cannot be said whom it was about, is not answered,
/// whatever a route gives out.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_read_that_cannot_be_written_down_is_not_answered() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let told = async || {
        (
            [("content-type", "application/json")],
            r#"{"secret":"Ada"}"#,
        )
    };
    let too_long = async || {
        let body = vec![b' '; (32 << 20) + 1];
        ([("content-type", "application/json")], body)
    };
    let app = Router::new()
        .route("/api/patients/{id}/notes", get(told))
        .route("/api/patients/search", get(too_long))
        .route("/api/things", get(too_long))
        .route_layer(axum::middleware::from_fn_with_state(
            state,
            read_audit_middleware,
        ));
    let one = format!("/api/patients/{}/notes", Uuid::new_v4());
    let (status, text) = ask(&app, ("GET", &one), Some("Sam"), None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    for path in [
        "/api/patients/ada/notes",
        "/api/patients/search",
        "/api/things",
    ] {
        let (status, text) = ask(&app, ("GET", path), Some("Sam"), None).await;
        assert!(status.is_server_error(), "{path}: {status}");
        assert!(!text.contains("Ada") && !text.contains("   "), "{path}");
    }
}
