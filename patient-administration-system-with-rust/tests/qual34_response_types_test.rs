//! QUAL-34: the `data` type each route declares in the OpenAPI document is what the route sends. For each
//! typed route the response body is read back into the declared Rust type through `ApiResponse<T>`, so a
//! field renamed or dropped on either side fails here. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::api::rest::handlers_contact::{OptOut, OptOutState};
use patient_administration_system::api::rest::router;
use patient_administration_system::api::{ApiResponse, Nothing};
use patient_administration_system::contact::Profile;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::models::appointment::{Appointment, CancelledBy};
use patient_administration_system::models::rtt::{RTTClockEvent, RTTPathway};
use patient_administration_system::models::waitlist::WaitlistEntry;
use patient_administration_system::scheduling::CancelDetails;
use patient_administration_system::standby::{Releases, StandbyEntry};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

async fn send(app: &axum::Router, method: &str, uri: &str, body: Option<Value>) -> Vec<u8> {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("if-match", "*");
    if uri.contains("/channel-optouts") {
        // Changing what a patient is sent needs a name (FND-13).
        req = req.header("x-user-id", "qual34");
    }
    if uri.starts_with("/api/analytics")
        || uri.starts_with("/api/noshow/fairness-audit")
        || uri.starts_with("/api/noshow/evaluation")
    {
        // A caller of its own: the budget is per caller, and a long-used database remembers the anonymous one's.
        req = req.header("x-user-id", format!("qual34-{}", Uuid::new_v4()));
    }
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let res = app
        .clone()
        .oneshot(
            req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), 1 << 22).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{method} {uri}: {}",
        String::from_utf8_lossy(&bytes)
    );
    bytes.to_vec()
}

async fn call<T: DeserializeOwned>(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> T {
    let bytes = send(app, method, uri, body).await;
    let envelope: ApiResponse<T> = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("{method} {uri} is not the declared type: {e}"));
    assert!(envelope.success, "{method} {uri}");
    envelope
        .data
        .unwrap_or_else(|| panic!("{method} {uri}: no data"))
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_waitlist_and_rtt_routes_send_the_types_they_declare() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let service = format!("svc-{}", Uuid::new_v4());
    let person = Uuid::new_v4();

    let entry: WaitlistEntry = call(
        &app,
        "POST",
        "/api/waitlist",
        Some(json!({"person_id": person, "target_service": service, "priority": "urgent"})),
    )
    .await;
    let listed: Vec<WaitlistEntry> = call(
        &app,
        "GET",
        &format!("/api/waitlist?service={service}"),
        None,
    )
    .await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, entry.id);

    let sched = common::new_schedule_for(&state.db, &service).await;
    let slot = common::free_slot(&state.db, sched.id, 12).await;
    let booked: Appointment = call(
        &app,
        "POST",
        &format!("/api/waitlist/{}/book", entry.id),
        Some(json!({"slot_id": slot.id})),
    )
    .await;
    assert_eq!(booked.person_id, person);

    let second: WaitlistEntry = call(
        &app,
        "POST",
        "/api/waitlist",
        Some(
            json!({"person_id": Uuid::new_v4(), "target_service": service, "priority": "routine"}),
        ),
    )
    .await;
    let removed: WaitlistEntry = call(
        &app,
        "DELETE",
        &format!("/api/waitlist/{}", second.id),
        None,
    )
    .await;
    assert_eq!(removed.id, second.id);

    let pathway: RTTPathway = call(
        &app,
        "POST",
        "/api/rtt/start",
        Some(json!({"person_id": person, "target_service": service})),
    )
    .await;
    for step in ["pause", "resume"] {
        let _: RTTClockEvent = call(
            &app,
            "POST",
            &format!("/api/rtt/{}/{step}", pathway.id),
            Some(json!({"reason": "patient away"})),
        )
        .await;
    }
    let _: RTTClockEvent = call(
        &app,
        "POST",
        &format!("/api/rtt/{}/stop", pathway.id),
        Some(json!({"reason": "treated"})),
    )
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_appointment_routes_send_the_types_they_declare() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let person = Uuid::new_v4();
    let sched = common::new_schedule(&state.db).await;
    let slot = common::free_slot(&state.db, sched.id, 15).await;

    let appt: Appointment = call(
        &app,
        "POST",
        &format!("/api/slots/{}/book", slot.id),
        Some(json!({"person_id": person})),
    )
    .await;
    let day = slot.start_datetime.strftime("%Y-%m-%dT00:00:00Z");
    let next = (slot.start_datetime + patient_administration_system::time::days(1))
        .strftime("%Y-%m-%dT00:00:00Z");
    let in_range: Vec<Appointment> = call(
        &app,
        "GET",
        &format!("/api/appointments?from={day}&to={next}"),
        None,
    )
    .await;
    assert!(in_range.iter().any(|a| a.id == appt.id));
    let mine: Vec<Appointment> = call(
        &app,
        "GET",
        &format!("/api/patients/{person}/appointments"),
        None,
    )
    .await;
    assert_eq!(mine.len(), 1);
    let _: Appointment = call(
        &app,
        "POST",
        &format!("/api/appointments/{}/check-in", appt.id),
        None,
    )
    .await;
    let _: Appointment = call(
        &app,
        "POST",
        &format!("/api/appointments/{}/complete", appt.id),
        None,
    )
    .await;
}

/// A response whose type only serialises cannot be read back into it, so its fields are compared with the
/// schema the OpenAPI document declares: every field sent is declared, and every declared required field is sent.
fn assert_fields_match_schema(schema_name: &str, sent: &Value) {
    use utoipa::OpenApi;
    let doc = serde_json::to_value(patient_administration_system::api::openapi::ApiDoc::openapi())
        .unwrap();
    // A flattened field makes the schema an `allOf` of a referenced schema and the rest: merge the parts.
    let schemas = &doc["components"]["schemas"];
    let top = &schemas[schema_name];
    let parts: Vec<&Value> = match top["allOf"].as_array() {
        Some(all) => all
            .iter()
            .map(|p| match p["$ref"].as_str() {
                Some(r) => &schemas[r.trim_start_matches("#/components/schemas/")],
                None => p,
            })
            .collect(),
        None => vec![top],
    };
    let mut declared = serde_json::Map::new();
    let mut required = Vec::new();
    for part in &parts {
        if let Some(p) = part["properties"].as_object() {
            declared.extend(p.clone());
        }
        required.extend(part["required"].as_array().into_iter().flatten().cloned());
    }
    assert!(!declared.is_empty(), "no schema {schema_name}");
    let schema = json!({ "required": required });
    let object = sent
        .as_object()
        .unwrap_or_else(|| panic!("{schema_name}: not an object: {sent}"));
    for key in object.keys() {
        assert!(
            declared.contains_key(key),
            "{schema_name}: `{key}` is sent but not declared"
        );
    }
    for required in schema["required"].as_array().into_iter().flatten() {
        let key = required.as_str().unwrap();
        assert!(
            object.contains_key(key),
            "{schema_name}: required `{key}` is not sent"
        );
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_tolerance_and_letter_template_routes_send_the_fields_they_declare() {
    use patient_administration_system::db::repositories::letter::LetterRepository;
    use patient_administration_system::models::communication::LetterTemplate;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());

    let status: Value = call(&app, "GET", "/api/tolerances/status?days=30", None).await;
    assert_fields_match_schema("ToleranceStatus", &status);

    let alerts: Vec<Value> = call(&app, "GET", "/api/tolerance-alerts", None).await;
    for a in alerts.iter().take(3) {
        assert_fields_match_schema("Alert", a);
    }

    let t = LetterTemplate::new(
        format!("q34-{}", Uuid::new_v4()),
        "Hello".into(),
        "Your appointment.".into(),
    );
    let t = LetterRepository::create_template(&state.db, &t)
        .await
        .unwrap();
    let one: Value = call(
        &app,
        "GET",
        &format!("/api/letter-templates/{}", t.id),
        None,
    )
    .await;
    assert_fields_match_schema("LetterTemplate", &one);
    let all: Vec<Value> = call(&app, "GET", "/api/letter-templates", None).await;
    assert!(all.iter().any(|x| x["id"] == one["id"]));
    for x in all.iter().take(3) {
        assert_fields_match_schema("LetterTemplate", x);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_history_due_check_adjustment_and_noshow_routes_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_adjustments::AppointmentAdjustments;
    use patient_administration_system::api::rest::handlers_waits::DueCheck;
    use patient_administration_system::history::HistoryRow;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let person = Uuid::new_v4();
    let sched = common::new_schedule(&state.db).await;
    let slot = common::free_slot(&state.db, sched.id, 18).await;
    let appt: Appointment = call(
        &app,
        "POST",
        &format!("/api/slots/{}/book", slot.id),
        Some(json!({"person_id": person})),
    )
    .await;

    let history: Vec<HistoryRow> = call(
        &app,
        "GET",
        &format!("/api/appointments/{}/history", appt.id),
        None,
    )
    .await;
    assert!(history.iter().any(|h| h.kind.as_deref() == Some("audit")));
    let _log: Vec<HistoryRow> = call(
        &app,
        "GET",
        &format!("/api/patients/{person}/contact-log"),
        None,
    )
    .await;

    let service = format!("svc-{}", Uuid::new_v4());
    let pathway: RTTPathway = call(
        &app,
        "POST",
        "/api/rtt/start",
        Some(json!({"person_id": person, "target_service": service})),
    )
    .await;
    // The list is every open pathway, oldest first, so on a busy database the new one is on a later page: read
    // them all, each page as the declared type.
    let mut due: Vec<DueCheck> = Vec::new();
    let mut uri = Some("/api/pathways/due-check?weeks=0&repeat_days=1&limit=500".to_string());
    while let Some(u) = uri.take() {
        let bytes = send(&app, "GET", &u, None).await;
        let page: ApiResponse<Vec<DueCheck>> = serde_json::from_slice(&bytes)
            .unwrap_or_else(|e| panic!("GET {u} is not the declared type: {e}"));
        assert!(page.success, "GET {u}");
        due.extend(page.data.unwrap_or_default());
        uri = page.meta.and_then(|m| m.next);
    }
    assert!(
        due.iter()
            .any(|d| d.pathway_id == pathway.id && d.person_id == person)
    );

    let asked: patient_administration_system::api::rest::handlers_waits::Asked = call(
        &app,
        "POST",
        &format!("/api/pathways/{}/still-needed-checks", pathway.id),
        Some(json!({"asked_by": "Nurse B"})),
    )
    .await;
    assert_ne!(asked.id, Uuid::nil());
    let proofed: patient_administration_system::api::rest::handlers_identity::Proofed = call(
        &app,
        "GET",
        &format!("/api/identity-proofings/qual34-{person}/check?person_id={person}"),
        None,
    )
    .await;
    assert!(!proofed.proofed, "nobody has proofed this account");

    let _adjustments: Vec<AppointmentAdjustments> = call(
        &app,
        "GET",
        &format!(
            "/api/reasonable-adjustments/for-appointments?ids={}",
            appt.id
        ),
        None,
    )
    .await;
    let shown: Value = call(
        &app,
        "GET",
        &format!("/api/noshow/for-appointments?ids={}", appt.id),
        None,
    )
    .await;
    assert_fields_match_schema("ShownAssessments", &shown);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_referral_routes_send_the_types_they_declare() {
    use patient_administration_system::referrals::{Booked, Created, Referral, ReferralStatus};

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let service = format!("svc-{}", Uuid::new_v4());
    let new = |n: u32| {
        json!({"person_id": Uuid::new_v4(), "source": "gp", "external_ref": format!("q34-{}-{n}", Uuid::new_v4()),
               "target_service": service, "reason": "knee"})
    };

    let created: Created = call(&app, "POST", "/api/referrals", Some(new(1))).await;
    assert!(!created.duplicate);
    let id = created.referral.id;
    let one: Referral = call(&app, "GET", &format!("/api/referrals/{id}"), None).await;
    assert_eq!(one.status, ReferralStatus::Received);
    let listed: Vec<Referral> = call(
        &app,
        "GET",
        &format!("/api/referrals?service={service}"),
        None,
    )
    .await;
    assert!(listed.iter().any(|r| r.id == id));

    let waitlisted: Referral = call(
        &app,
        "POST",
        &format!("/api/referrals/{id}/waitlist"),
        Some(json!({"priority": "urgent"})),
    )
    .await;
    assert_eq!(waitlisted.status, ReferralStatus::Waitlisted);
    let closed: Referral = call(
        &app,
        "POST",
        &format!("/api/referrals/{id}/close"),
        Some(json!({"reason": "no longer needed"})),
    )
    .await;
    assert_eq!(closed.status, ReferralStatus::Closed);

    let second: Created = call(&app, "POST", "/api/referrals", Some(new(2))).await;
    let triaged: Referral = call(
        &app,
        "POST",
        &format!("/api/referrals/{}/triage", second.referral.id),
        Some(json!({"outcome": "returned_with_advice", "triaged_by": "Dr B"})),
    )
    .await;
    assert_eq!(triaged.status, ReferralStatus::ReturnedWithAdvice);

    let third: Created = call(&app, "POST", "/api/referrals", Some(new(3))).await;
    let sched = common::new_schedule_for(&state.db, &service).await;
    let _slot = common::free_slot(&state.db, sched.id, 20).await;
    let booked: Booked = call(
        &app,
        "POST",
        &format!("/api/referrals/{}/book-first-available", third.referral.id),
        None,
    )
    .await;
    assert_eq!(booked.referral.status, ReferralStatus::Booked);
    assert_eq!(booked.referral.appointment_id, Some(booked.appointment.id));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_patient_record_routes_send_the_types_they_declare() {
    use patient_administration_system::adjustments::Adjustment;
    use patient_administration_system::db::repositories::{
        coverage::CoverageRepository, encounter::EncounterRepository,
    };
    use patient_administration_system::models::consent::{Consent, ConsentType};
    use patient_administration_system::models::coverage::Coverage;
    use patient_administration_system::models::encounter::{Encounter, EncounterClass};
    use patient_administration_system::proxy::Authority;
    use patient_administration_system::waits::PatientWaits;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let person = Uuid::new_v4();
    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();

    let consent = Consent::new(person, ConsentType::DataProcessing, today);
    let made: Consent = call(
        &app,
        "POST",
        &format!("/api/patients/{person}/consents"),
        Some(serde_json::to_value(&consent).unwrap()),
    )
    .await;
    assert_eq!(made.person_id, person);
    let consents: Vec<Consent> = call(
        &app,
        "GET",
        &format!("/api/patients/{person}/consents"),
        None,
    )
    .await;
    assert_eq!(consents.len(), 1);

    CoverageRepository::create(&state.db, &Coverage::new(person, "Payer", "P-1"))
        .await
        .unwrap();
    let coverages: Vec<Coverage> = call(
        &app,
        "GET",
        &format!("/api/patients/{person}/coverages"),
        None,
    )
    .await;
    assert_eq!(coverages.len(), 1);

    EncounterRepository::create(
        &state.db,
        &Encounter::new(person, EncounterClass::Outpatient),
    )
    .await
    .unwrap();
    let encounters: Vec<Encounter> = call(
        &app,
        "GET",
        &format!("/api/patients/{person}/encounters"),
        None,
    )
    .await;
    assert_eq!(encounters.len(), 1);

    let granted: Authority = call(
        &app,
        "POST",
        &format!("/api/patients/{person}/proxies"),
        Some(
            json!({"proxy_person_id": Uuid::new_v4(), "relationship": "daughter",
                    "basis": "patient_consent", "scopes": ["receive", "confirm"],
                    "expires_at": jiff::Timestamp::now() + patient_administration_system::time::days(30),
                    "recorded_by": "Nurse A"}),
        ),
    )
    .await;
    assert_eq!(granted.person_id, person);
    let proxies: Vec<Authority> = call(
        &app,
        "GET",
        &format!("/api/patients/{person}/proxies"),
        None,
    )
    .await;
    assert_eq!(proxies.len(), 1);

    let adjustment: Adjustment = call(
        &app,
        "POST",
        &format!("/api/patients/{person}/reasonable-adjustments"),
        Some(json!({"code": "large_print", "recorded_by": "Nurse A"})),
    )
    .await;
    assert_eq!(adjustment.code, "large_print");
    let adjustments: Vec<Adjustment> = call(
        &app,
        "GET",
        &format!("/api/patients/{person}/reasonable-adjustments"),
        None,
    )
    .await;
    assert_eq!(adjustments.len(), 1);

    let waits: PatientWaits =
        call(&app, "GET", &format!("/api/patients/{person}/waits"), None).await;
    assert_eq!(waits.person_id, person);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_admission_routes_send_the_types_they_declare() {
    use patient_administration_system::adt::AdmissionResult;
    use patient_administration_system::api::rest::handlers_adt::{Reinstated, Reverted};
    use patient_administration_system::models::Address;
    use patient_administration_system::models::admission::{Admission, Discharge, Transfer};
    use patient_administration_system::models::encounter::Encounter;
    use patient_administration_system::models::facility::{Bed, Facility, Room, Ward};

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let unique = Uuid::new_v4().simple().to_string();
    let facility = Facility::new("F".into(), format!("F{unique}"), Address::default());
    let _: Value = call(&app, "POST", "/api/facilities", Some(json!(facility))).await;
    let ward = Ward::new(facility.id, "W".into(), format!("W{unique}"), 4);
    let _: Value = call(&app, "POST", "/api/wards", Some(json!(ward))).await;
    let room = Room::new(ward.id, "R".into(), format!("R{unique}"));
    let _: Value = call(&app, "POST", "/api/rooms", Some(json!(room))).await;
    let mut beds = Vec::new();
    for n in 0..4 {
        let bed = Bed::new(room.id, format!("B{n}"), format!("B{n}{unique}"));
        let _: Value = call(&app, "POST", "/api/beds", Some(json!(bed))).await;
        beds.push(bed.id);
    }
    let person = Uuid::new_v4();
    let at = |bed: Uuid, who: Uuid| json!({"person_id": who, "bed_id": bed});

    let _: Encounter = call(
        &app,
        "POST",
        "/api/admissions/pre-admit",
        Some(at(beds[0], person)),
    )
    .await;
    let _: Encounter = call(
        &app,
        "POST",
        "/api/admissions/cancel-pre-admit",
        Some(at(beds[0], person)),
    )
    .await;

    let admitted: AdmissionResult =
        call(&app, "POST", "/api/admissions", Some(at(beds[0], person))).await;
    let id = admitted.admission.id;
    let _: Encounter = call(
        &app,
        "POST",
        &format!("/api/admissions/{id}/leave-start"),
        None,
    )
    .await;
    let _: Encounter = call(
        &app,
        "POST",
        &format!("/api/admissions/{id}/leave-end"),
        None,
    )
    .await;

    let moved: Transfer = call(
        &app,
        "POST",
        &format!("/api/admissions/{id}/transfer"),
        Some(json!({"new_bed_id": beds[1]})),
    )
    .await;
    assert_eq!(moved.to_bed_id, beds[1]);
    let undone: Reverted = call(
        &app,
        "POST",
        &format!("/api/admissions/{id}/cancel-transfer"),
        None,
    )
    .await;
    assert!(undone.reverted);

    let out: Discharge = call(
        &app,
        "POST",
        &format!("/api/admissions/{id}/discharge"),
        None,
    )
    .await;
    assert_eq!(out.admission_id, id);
    let back: Reinstated = call(
        &app,
        "POST",
        &format!("/api/admissions/{id}/cancel-discharge"),
        None,
    )
    .await;
    assert!(back.reinstated);

    let _: Encounter = call(
        &app,
        "POST",
        &format!("/api/admissions/{id}/change-to-outpatient"),
        None,
    )
    .await;
    let _: AdmissionResult = call(
        &app,
        "POST",
        "/api/admissions/change-to-inpatient",
        Some(at(beds[3], person)),
    )
    .await;

    let other = Uuid::new_v4();
    let second: AdmissionResult =
        call(&app, "POST", "/api/admissions", Some(at(beds[2], other))).await;
    let cancelled: Admission = call(
        &app,
        "POST",
        &format!("/api/admissions/{}/cancel-admit", second.admission.id),
        None,
    )
    .await;
    assert_eq!(cancelled.id, second.admission.id);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_noshow_status_and_rollout_routes_send_what_they_declare() {
    use patient_administration_system::noshow::{Evaluation, FairnessAudit, ModelCard, RolloutRow};

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());

    let status: Value = call(&app, "GET", "/api/noshow/status", None).await;
    assert_fields_match_schema("noshow.Status", &status);
    let rollout: Vec<RolloutRow> = call(&app, "GET", "/api/noshow/rollout", None).await;
    let _ = rollout;

    // The reviewer's documents. They work while the score is off: evidence comes before approval.
    let card: ModelCard = call(&app, "GET", "/api/noshow/model-card", None).await;
    assert!(card.never.iter().any(|x| x.contains("overbook")));
    assert_eq!(card.weights.weekday.len(), 7);
    let audit: FairnessAudit = call(&app, "GET", "/api/noshow/fairness-audit?days=30", None).await;
    assert_eq!(audit.days, 30);
    for cell in &audit.cells {
        // A hidden cell carries none of the figures; a shown one carries all of them.
        assert_eq!(cell.suppressed, cell.appointments.is_none(), "{cell:?}");
        assert_eq!(cell.suppressed, cell.calibration_gap.is_none(), "{cell:?}");
    }
    let evaluation: Evaluation = call(&app, "GET", "/api/noshow/evaluation?days=30", None).await;
    assert_eq!(evaluation.days, 30);
    for cell in &evaluation.calibration {
        assert_eq!(cell.suppressed, cell.appointments.is_none(), "{cell:?}");
    }
    // `GET /api/appointments/{id}/noshow` is typed (`Shown`) but refused while the score is off, and
    // switching it on needs the two approvals, so it is not read back here.
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_facility_ward_room_and_bed_routes_send_the_types_they_declare() {
    use patient_administration_system::models::Address;
    use patient_administration_system::models::facility::{Bed, Facility, Room, Ward};
    use patient_administration_system::resources::WardOccupancy;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let unique = Uuid::new_v4().simple().to_string();

    let facility = Facility::new("F".into(), format!("F{unique}"), Address::default());
    let made: Facility = call(&app, "POST", "/api/facilities", Some(json!(facility))).await;
    let _: Facility = call(&app, "GET", &format!("/api/facilities/{}", made.id), None).await;
    let all: Vec<Facility> = call(&app, "GET", "/api/facilities", None).await;
    assert!(all.iter().any(|f| f.id == made.id));

    let ward = Ward::new(made.id, "W".into(), format!("W{unique}"), 4);
    let ward: Ward = call(&app, "POST", "/api/wards", Some(json!(ward))).await;
    let _: Ward = call(&app, "GET", &format!("/api/wards/{}", ward.id), None).await;
    let wards: Vec<Ward> = call(
        &app,
        "GET",
        &format!("/api/facilities/{}/wards", made.id),
        None,
    )
    .await;
    assert_eq!(wards.len(), 1);

    let room = Room::new(ward.id, "R".into(), format!("R{unique}"));
    let room: Room = call(&app, "POST", "/api/rooms", Some(json!(room))).await;
    let _: Room = call(&app, "GET", &format!("/api/rooms/{}", room.id), None).await;
    let rooms: Vec<Room> = call(&app, "GET", &format!("/api/wards/{}/rooms", ward.id), None).await;
    assert_eq!(rooms.len(), 1);

    let bed = Bed::new(room.id, "B".into(), format!("B{unique}"));
    let bed: Bed = call(&app, "POST", "/api/beds", Some(json!(bed))).await;
    let _: Bed = call(&app, "GET", &format!("/api/beds/{}", bed.id), None).await;
    let beds: Vec<Bed> = call(&app, "GET", &format!("/api/wards/{}/beds", ward.id), None).await;
    assert_eq!(beds.len(), 1);
    let _: Bed = call(
        &app,
        "PUT",
        &format!("/api/beds/{}/status", bed.id),
        Some(json!({"status": "out_of_service"})),
    )
    .await;
    let occupancy: WardOccupancy = call(
        &app,
        "GET",
        &format!("/api/wards/{}/occupancy", ward.id),
        None,
    )
    .await;
    assert_eq!(occupancy.total_beds, 1);
    assert_eq!(occupancy.out_of_service, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_letter_routes_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_letters::{Preview, TemplateGroup};
    use patient_administration_system::communication::sms_length::{Encoding, SmsLength};
    use patient_administration_system::models::communication::{
        DeliveryChannel, GeneratedLetter, LetterTemplate,
    };
    use patient_administration_system::upstream::{Person, StubPersonClient};
    use std::sync::Arc;

    let person = Uuid::new_v4();
    let mut data = serde_json::Map::new();
    data.insert(
        "name".into(),
        json!({ "given": "Ada", "family": "Lovelace" }),
    );
    let stub = Arc::new(StubPersonClient::new());
    stub.insert(Person { id: person, data });
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub);
    let app = router(state);

    let name = format!("q34-{}", Uuid::new_v4());
    let template: LetterTemplate = call(
        &app,
        "POST",
        "/api/letter-templates",
        Some(json!({
            "id": Uuid::nil(), "name": name, "locale": "en-001", "subject": "Hello {{ patient.name.given }}",
            "body_tera": "See you soon.", "channels": ["print"], "required_variables": [],
            "active": false,
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        })),
    )
    .await;
    assert_eq!(template.name, name);

    let preview: Preview = call(
        &app,
        "POST",
        "/api/letters/preview",
        Some(json!({"template_id": template.id, "person_id": person})),
    )
    .await;
    assert_eq!(preview.rendered_subject, "Hello Ada");
    assert_eq!(preview.sms.encoding, Encoding::Gsm7);

    let letter: GeneratedLetter = call(
        &app,
        "POST",
        "/api/letters/generate",
        Some(json!({"template_id": template.id, "person_id": person, "channel": "print"})),
    )
    .await;
    let again: GeneratedLetter =
        call(&app, "GET", &format!("/api/letters/{}", letter.id), None).await;
    assert_eq!(again.id, letter.id);
    assert_eq!(again.channel, DeliveryChannel::Print);
    let sent: GeneratedLetter = call(
        &app,
        "POST",
        &format!("/api/letters/{}/sent", letter.id),
        Some(json!({})),
    )
    .await;
    assert_eq!(sent.id, letter.id);
    let returned: patient_administration_system::receipts::Receipt = call(
        &app,
        "POST",
        &format!("/api/letters/{}/returned", letter.id),
        Some(json!({"reason": "gone_away"})),
    )
    .await;
    assert_eq!(returned.letter_id, letter.id);
    let receipts: Vec<patient_administration_system::receipts::LetterReceipt> = call(
        &app,
        "GET",
        &format!("/api/letters/{}/receipts", letter.id),
        None,
    )
    .await;
    assert_eq!(receipts.len(), 1);

    let sms: SmsLength = call(
        &app,
        "POST",
        "/api/letter-templates/check-sms",
        Some(json!({"body_tera": "Dydd Mawrth ŵ", "locale": "cy"})),
    )
    .await;
    assert_eq!(sms.encoding, Encoding::Ucs2);
    assert_eq!(sms.forced_by, Some('ŵ'));

    let group: TemplateGroup = call(
        &app,
        "POST",
        "/api/letter-template-groups",
        Some(json!({
            "name": format!("q34g-{}", Uuid::new_v4()),
            "channels": ["sms"],
            "variants": [
                {"locale": "en-001", "subject": "Hi", "body_tera": "See you."},
                {"locale": "cy-001", "subject": "Helo", "body_tera": "Welai chi."},
            ],
        })),
    )
    .await;
    assert_eq!(group.variants.len(), 2);
    assert!(group.variants.iter().all(|v| v.sms.is_some()));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_standby_and_slot_release_routes_send_the_types_they_declare() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let service = format!("svc-{}", Uuid::new_v4());
    let schedule = common::new_schedule_for(&state.db, &service).await.id;
    let ctx = UserContext::system();

    let entry: StandbyEntry = call(
        &app,
        "POST",
        "/api/standby",
        Some(json!({"person_id": Uuid::new_v4(), "service_type": service})),
    )
    .await;
    let listed: Vec<StandbyEntry> = call(
        &app,
        "GET",
        &format!("/api/standby?service_type={service}"),
        None,
    )
    .await;
    assert!(listed.iter().any(|e| e.id == entry.id));

    // A cancelled booking releases its slot.
    let slot = common::free_slot(&state.db, schedule, 6).await;
    let appointment = state
        .scheduling
        .book_slot(slot.id, Uuid::new_v4(), &ctx)
        .await
        .unwrap();
    state
        .scheduling
        .cancel_with(
            appointment.id,
            CancelDetails {
                cancelled_by: CancelledBy::Patient,
                barrier_code: None,
                legacy_reason: None,
            },
            &ctx,
        )
        .await
        .unwrap();
    // A window of the last minute keeps the body small however much the database holds.
    let from = (jiff::Timestamp::now() - jiff::SignedDuration::from_mins(1)).to_string();
    let releases: Releases = call(
        &app,
        "GET",
        &format!(
            "/api/slot-releases?status=open&from={}",
            from.replace('+', "%2B")
        ),
        None,
    )
    .await;
    let release = releases
        .releases
        .iter()
        .find(|r| r.slot_id == slot.id)
        .expect("the cancelled slot is released");
    assert!(releases.summary.total >= 1);

    let candidates: Vec<StandbyEntry> = call(
        &app,
        "GET",
        &format!("/api/slot-releases/{}/candidates", release.id),
        None,
    )
    .await;
    assert!(candidates.iter().all(|c| c.active));
    let _: patient_administration_system::api::rest::handlers_offers::OfferNow = call(
        &app,
        "POST",
        &format!("/api/slot-releases/{}/offer", release.id),
        None,
    )
    .await;
    let _: Vec<patient_administration_system::backfill::ReleaseOffer> = call(
        &app,
        "GET",
        &format!("/api/slot-releases/{}/offers", release.id),
        None,
    )
    .await;

    let booked: Appointment = call(
        &app,
        "POST",
        &format!("/api/standby/{}/book", entry.id),
        Some(json!({"slot_id": slot.id})),
    )
    .await;
    assert_eq!(booked.person_id, entry.person_id);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_contact_profile_and_opt_out_routes_send_the_types_they_declare() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let person = Uuid::new_v4();
    let url = format!("/api/patients/{person}/communication-profile");

    let put: Profile = call(
        &app,
        "PUT",
        &url,
        Some(json!({"mobile": "+44 7700 900123", "accessibility_needs": ["audio"]})),
    )
    .await;
    assert_eq!(put.row.person_id, person);
    let got: Profile = call(&app, "GET", &url, None).await;
    assert_eq!(got.row.mobile_e164, put.row.mobile_e164);
    let verified: Profile = call(
        &app,
        "POST",
        &format!("{url}/verify-mobile"),
        Some(json!({"method": "portal"})),
    )
    .await;
    assert!(!verified.mobile_stale);
    let _: Vec<Profile> = call(
        &app,
        "GET",
        "/api/communication-profiles/stale?older_than_days=365&limit=5",
        None,
    )
    .await;

    let optouts = format!("/api/patients/{person}/channel-optouts");
    let added: OptOutState = call(&app, "POST", &optouts, Some(json!({"channel": "sms"}))).await;
    assert!(added.opted_out);
    let listed: Vec<OptOut> = call(&app, "GET", &optouts, None).await;
    assert!(listed.iter().any(|o| o.channel == "sms"));
    let removed: OptOutState = call(&app, "DELETE", &format!("{optouts}/sms"), None).await;
    assert!(!removed.opted_out);

    let checked: patient_administration_system::identifiers::IdentifierChecked = call(
        &app,
        "POST",
        "/api/validate/identifier",
        Some(json!({"system": "https://fhir.nhs.uk/Id/nhs-number", "value": "943 476 5919"})),
    )
    .await;
    assert!(checked.valid);
    assert_eq!(checked.value, "9434765919");
    let schemes: Vec<patient_administration_system::identifiers::IdentifierScheme> =
        call(&app, "GET", "/api/identifier-schemes", None).await;
    assert!(schemes.iter().any(|s| s.code == "gb-nhs-number"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_coverage_routes_send_the_types_they_declare() {
    use patient_administration_system::models::coverage::{Coverage, CoverageStatus};

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let person = Uuid::new_v4();

    let mut coverage = Coverage::new(person, "Payer", "P-1");
    let created: Coverage = call(
        &app,
        "POST",
        "/api/coverages",
        Some(serde_json::to_value(&coverage).unwrap()),
    )
    .await;
    assert_eq!(created.person_id, person);
    let url = format!("/api/coverages/{}", created.id);
    let got: Coverage = call(&app, "GET", &url, None).await;
    assert_eq!(got.id, created.id);
    coverage.payor_name = "Other payer".into();
    let updated: Coverage = call(
        &app,
        "PUT",
        &url,
        Some(serde_json::to_value(&coverage).unwrap()),
    )
    .await;
    assert_eq!(updated.payor_name, "Other payer");
    let cancelled: Coverage = call(&app, "DELETE", &url, None).await;
    assert_eq!(cancelled.status, CoverageStatus::Cancelled);
    let none: Vec<Coverage> = call(
        &app,
        "GET",
        &format!("/api/accounts/{}/coverages", Uuid::new_v4()),
        None,
    )
    .await;
    assert!(none.is_empty());
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_encounter_routes_send_the_types_they_declare() {
    use patient_administration_system::db::repositories::encounter::EncounterRepository;
    use patient_administration_system::models::encounter::{
        Encounter, EncounterClass, EncounterStatus,
    };

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let person = Uuid::new_v4();
    let first = EncounterRepository::create(
        &state.db,
        &Encounter::new(person, EncounterClass::Outpatient),
    )
    .await
    .unwrap();
    let second = EncounterRepository::create(
        &state.db,
        &Encounter::new(person, EncounterClass::Outpatient),
    )
    .await
    .unwrap();

    let got: Encounter = call(&app, "GET", &format!("/api/encounters/{}", first.id), None).await;
    assert_eq!(got.id, first.id);
    let arrived: Encounter = call(
        &app,
        "PUT",
        &format!("/api/encounters/{}/status", first.id),
        Some(json!({"status": "arrived"})),
    )
    .await;
    assert_eq!(arrived.status, EncounterStatus::Arrived);
    let cancelled: Encounter = call(
        &app,
        "POST",
        &format!("/api/encounters/{}/cancel", second.id),
        None,
    )
    .await;
    assert_eq!(cancelled.status, EncounterStatus::Cancelled);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_series_and_consent_revoke_routes_send_the_types_they_declare() {
    use patient_administration_system::models::appointment_series::{
        AppointmentSeries, SeriesStatus,
    };
    use patient_administration_system::models::consent::{Consent, ConsentStatus, ConsentType};
    use patient_administration_system::scheduling::series::{
        CreateSeriesResult, SeriesWithOccurrences,
    };

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let person = Uuid::new_v4();

    let start =
        (jiff::Timestamp::now() + patient_administration_system::time::days(30)).to_string();
    let created: CreateSeriesResult = call(
        &app,
        "POST",
        "/api/appointment-series",
        Some(json!({
            "person_id": person,
            "service_type": "physio",
            "start_datetime": start,
            "duration_minutes": 30,
            "rule": {"frequency": "weekly", "interval": 1, "end": {"kind": "count", "count": 3}},
        })),
    )
    .await;
    assert_eq!(created.appointments.len(), 3);
    let url = format!("/api/appointment-series/{}", created.series.id);
    let got: SeriesWithOccurrences = call(&app, "GET", &url, None).await;
    assert_eq!(got.appointments.len(), 3);
    let listed: Vec<AppointmentSeries> = call(
        &app,
        "GET",
        &format!("/api/patients/{person}/appointment-series"),
        None,
    )
    .await;
    assert_eq!(listed.len(), 1);
    let cancelled: SeriesWithOccurrences = call(&app, "POST", &format!("{url}/cancel"), None).await;
    assert_eq!(cancelled.series.status, SeriesStatus::Cancelled);

    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    let consent: Consent = call(
        &app,
        "POST",
        &format!("/api/patients/{person}/consents"),
        Some(
            serde_json::to_value(Consent::new(person, ConsentType::DataProcessing, today)).unwrap(),
        ),
    )
    .await;
    let revoked: Consent = call(
        &app,
        "POST",
        &format!("/api/consents/{}/revoke", consent.id),
        None,
    )
    .await;
    assert_eq!(revoked.status, ConsentStatus::Revoked);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_subscription_routes_send_the_types_they_declare() {
    use patient_administration_system::subscriptions::{Subscription, SubscriptionState};

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let created: Subscription = call(
        &app,
        "POST",
        "/api/admin/subscriptions",
        Some(json!({
            "topic": "appointment",
            "endpoint": "https://example.org/hook",
            "created_by": "qual34",
        })),
    )
    .await;
    assert_eq!(created.status, SubscriptionState::Active);
    let listed: Vec<Subscription> = call(&app, "GET", "/api/admin/subscriptions", None).await;
    assert!(listed.iter().any(|s| s.id == created.id));
    let ended: Subscription = call(
        &app,
        "DELETE",
        &format!("/api/admin/subscriptions/{}", created.id),
        None,
    )
    .await;
    assert_eq!(ended.status, SubscriptionState::Off);
    assert!(ended.ended_at.is_some());
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_pifu_routes_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_pifu::{Handled, Reviewed};
    use patient_administration_system::pifu::{
        Episode, EpisodeStatus, Request as PifuRequest, UptakeReport,
    };

    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let app = router(state);
    let person = Uuid::new_v4();
    let episode: Episode = call(
        &app,
        "POST",
        &format!("/api/patients/{person}/pifu"),
        Some(json!({
            "service_type": "qual34-pifu",
            "conditions": "Ring us if the pain returns or you cannot walk to the shops.",
            "expires_at": jiff::Timestamp::now() + patient_administration_system::time::days(60),
            "opened_by": "Dr Evans",
        })),
    )
    .await;
    assert_eq!(episode.status, EpisodeStatus::Active);
    let requested: PifuRequest = call(
        &app,
        "POST",
        &format!("/api/pifu/{}/request", episode.id),
        Some(json!({ "channel": "text" })),
    )
    .await;
    assert_eq!(requested.episode_id, episode.id);
    let queue: Vec<PifuRequest> = call(&app, "GET", "/api/pifu/requests", None).await;
    assert!(queue.iter().any(|r| r.id == requested.id));
    let handled: Handled = call(
        &app,
        "POST",
        &format!("/api/pifu/requests/{}/handle", requested.id),
        Some(json!({ "handled_by": "Booker" })),
    )
    .await;
    assert_eq!(handled.status, "handled");
    let _due: Vec<Episode> = call(&app, "GET", "/api/pifu/due-reviews", None).await;
    let report: UptakeReport = call(&app, "GET", "/api/reports/pifu", None).await;
    assert!(!report.cells.is_empty());

    // The window has not ended, so a review is refused; end it, then discharge.
    db.batch(&format!(
        "UPDATE pifu_episodes SET opened_at = now() - interval '2 days', \
             expires_at = now() - interval '1 day' WHERE id = '{}'",
        episode.id
    ))
    .await
    .unwrap();
    let due: Vec<Episode> = call(&app, "GET", "/api/pifu/due-reviews", None).await;
    assert!(due.iter().any(|e| e.id == episode.id));
    let reviewed: Reviewed = call(
        &app,
        "POST",
        &format!("/api/pifu/{}/review", episode.id),
        Some(json!({ "decision": "discharge", "reviewed_by": "Dr Evans" })),
    )
    .await;
    assert_eq!(reviewed.decision, "discharge");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_session_template_routes_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_clinic_templates::{
        RingFenced, TemplateCreated, TemplateVersion,
    };
    use patient_administration_system::clinic_templates::{Generated, TemplateView};

    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let schedule = common::new_schedule(&db).await;
    let app = router(state);
    let day = (jiff::Timestamp::now() + patient_administration_system::time::days(14))
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();

    let created: TemplateCreated = call(
        &app,
        "POST",
        "/api/session-templates",
        Some(json!({ "schedule_id": schedule.id, "name": "qual34", "created_by": "Manager A" })),
    )
    .await;
    let proposed: TemplateVersion = call(
        &app,
        "POST",
        &format!("/api/session-templates/{}/versions", created.id),
        Some(json!({
            "weekday": day.weekday().to_monday_one_offset(),
            "start_time": "09:00:00",
            "slot_minutes": 20,
            "effective_from": day,
            "lines": [{ "slot_type": "new", "slots": 2, "ring_fenced": false }],
            "proposed_by": "Manager A",
        })),
    )
    .await;
    assert_eq!(proposed.id, created.id);
    let approved: TemplateVersion = call(
        &app,
        "POST",
        &format!(
            "/api/session-templates/{}/versions/{}/approve",
            created.id, proposed.version
        ),
        Some(json!({ "approved_by": "Manager B" })),
    )
    .await;
    assert_eq!(approved.version, proposed.version);
    let listed: Vec<TemplateView> = call(
        &app,
        "GET",
        &format!("/api/session-templates?schedule_id={}", schedule.id),
        None,
    )
    .await;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].versions[0].approved_by.as_deref(),
        Some("Manager B")
    );
    let generated: Generated = call(
        &app,
        "POST",
        &format!("/api/session-templates/{}/generate", created.id),
        Some(json!({ "from": day, "to": day, "generated_by": "Manager B" })),
    )
    .await;
    assert_eq!(generated.created, 2);

    let slot: Uuid = db
        .one(Stmt::new(
            "SELECT id FROM slots WHERE template_id = $1 LIMIT 1",
            [created.id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .col("id")
        .unwrap();
    let held: RingFenced = call(
        &app,
        "PUT",
        &format!("/api/slots/{slot}/ring-fence"),
        Some(json!({ "ring_fenced": true, "set_by": "Manager B" })),
    )
    .await;
    assert!(held.ring_fenced);

    // The report only serialises (`method` is a `&'static str`), so its fields are compared with the schema.
    let bytes = send(
        &app,
        "GET",
        &format!(
            "/api/capacity/report?service_type={}&from={}&to={}",
            schedule.service_type,
            jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ"),
            (jiff::Timestamp::now() + patient_administration_system::time::days(28))
                .strftime("%Y-%m-%dT%H:%M:%SZ"),
        ),
        None,
    )
    .await;
    let envelope: ApiResponse<Value> = serde_json::from_slice(&bytes).unwrap();
    let report = envelope.data.expect("a report");
    assert_fields_match_schema("CapacityReport", &report);
    for row in report["by_type"].as_array().unwrap() {
        assert_fields_match_schema("TypeRow", row);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_billing_routes_send_the_types_they_declare() {
    use patient_administration_system::models::billing::{
        Account, AccountStatus, Charge, Invoice, InvoiceStatus, Payment,
    };

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let account: Account = call(
        &app,
        "POST",
        "/api/accounts",
        Some(json!({ "person_id": Uuid::new_v4(), "currency": "GBP" })),
    )
    .await;
    assert_eq!(account.status, AccountStatus::Open);
    let charge: Charge = call(
        &app,
        "POST",
        "/api/charges",
        Some(json!({
            "account_id": account.id,
            "code": "OPA01",
            "description": "Outpatient appointment",
            "amount_value": "12.50",
            "amount_currency": "GBP",
        })),
    )
    .await;
    assert_eq!(charge.amount.currency.0, "GBP");
    let invoice: Invoice = call(
        &app,
        "POST",
        "/api/invoices",
        Some(json!({ "account_id": account.id, "charge_ids": [charge.id] })),
    )
    .await;
    assert_eq!(invoice.status, InvoiceStatus::Finalized);
    assert_eq!(invoice.charge_ids, vec![charge.id]);
    let payment: Payment = call(
        &app,
        "POST",
        "/api/payments",
        Some(json!({
            "invoice_id": invoice.id,
            "amount_value": "12.50",
            "amount_currency": "GBP",
            "method": "card",
        })),
    )
    .await;
    assert_eq!(payment.invoice_id, invoice.id);
    let closed: Account = call(
        &app,
        "POST",
        &format!("/api/accounts/{}/close", account.id),
        None,
    )
    .await;
    assert_eq!(closed.status, AccountStatus::Closed);
    assert!(closed.closed_at.is_some());
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_triage_routes_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_triage::FirstContact;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let app = router(state);
    let enc = Uuid::new_v4();
    db.run(Stmt::new("INSERT INTO encounters (id, person_id, class, status, period_start, created_at, updated_at) \
         VALUES ($1, $2, 'emergency', 'arrived', now() - interval '5 minutes', now(), now())",
        [enc.into(), Uuid::new_v4().into()],
    ))
    .await
    .unwrap();

    // These types only serialise (they hold `&'static str`), so their fields are compared with the schema.
    let recorded: Value = call(
        &app,
        "POST",
        &format!("/api/encounters/{enc}/triage"),
        Some(json!({
            "triage_system": "mts",
            "category": "urgent",
            "assessed_by": "Nurse Hall",
        })),
    )
    .await;
    assert_fields_match_schema("TriageAssessment", &recorded);
    let history: Vec<Value> =
        call(&app, "GET", &format!("/api/encounters/{enc}/triage"), None).await;
    assert_eq!(history.len(), 1);
    assert_fields_match_schema("TriageAssessment", &history[0]);

    let queue: Vec<Value> = call(&app, "GET", "/api/triage/queue", None).await;
    let mine = queue
        .iter()
        .find(|e| e["encounter_id"] == json!(enc))
        .expect("the encounter is in the queue");
    assert_fields_match_schema("triage.QueueEntry", mine);

    let first: FirstContact = call(
        &app,
        "POST",
        &format!("/api/encounters/{enc}/first-contact"),
        Some(json!({ "seen_by": "Dr Evans" })),
    )
    .await;
    assert_eq!(first.encounter_id, enc);

    let waits: Value = call(&app, "GET", "/api/triage/waits", None).await;
    assert_fields_match_schema("triage.WaitsReport", &waits);
    for row in waits["by_category"].as_array().unwrap() {
        assert_fields_match_schema("CategoryWaits", row);
    }
    for row in waits["past_target"].as_array().unwrap() {
        assert_fields_match_schema("PastTarget", row);
    }
}

/// A success that has nothing to return: `data` must be `null`, as `Nothing` declares.
async fn call_nothing(app: &axum::Router, method: &str, uri: &str, body: Option<Value>) {
    let bytes = send(app, method, uri, body).await;
    let envelope: ApiResponse<Nothing> = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("{method} {uri} is not the declared type: {e}"));
    assert!(envelope.success, "{method} {uri}");
    assert!(envelope.data.is_none(), "{method} {uri}: data is not null");
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_routes_with_nothing_to_return_send_a_null_data() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let person = Uuid::new_v4();

    let who = |p: &str| format!("/api/patients/{person}/{p}");
    call_nothing(
        &app,
        "PUT",
        &who("transport-eligibility"),
        Some(json!({"eligible_by": "qual34", "basis": "mobility"})),
    )
    .await;
    call_nothing(&app, "DELETE", &who("transport-eligibility"), None).await;
    call_nothing(
        &app,
        "PUT",
        &who("transport-consent"),
        Some(json!({"recorded_by": "qual34", "basis": "Art. 6(1)(e)"})),
    )
    .await;
    call_nothing(&app, "DELETE", &who("transport-consent"), None).await;
    call_nothing(
        &app,
        "PUT",
        &who("whatsapp-optin"),
        Some(json!({"source": "portal", "recorded_by": "qual34"})),
    )
    .await;
    call_nothing(&app, "DELETE", &who("whatsapp-optin"), None).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_print_queue_support_and_interpreter_routes_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_interpreter::NeedRecorded;
    use patient_administration_system::api::rest::handlers_print::PrintQueue;
    use patient_administration_system::api::rest::handlers_support::Raised;
    use patient_administration_system::interpreter::UnconfirmedRequest;
    use patient_administration_system::support::SupportFlag;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let person = Uuid::new_v4();

    let queue: PrintQueue = call(&app, "GET", "/api/print-queue?limit=5", None).await;
    assert!(queue.waiting >= queue.letters.len() as i64);

    let raised: Raised = call(
        &app,
        "POST",
        "/api/support-flags",
        Some(json!({"person_id": person, "kind": "needs_support_call", "created_by": "qual34"})),
    )
    .await;
    let open: Vec<SupportFlag> = call(&app, "GET", "/api/support-flags/open?limit=100", None).await;
    assert!(open.iter().all(|f| f.id != Uuid::nil()));
    assert_ne!(raised.id, Uuid::nil());

    let need: NeedRecorded = call(
        &app,
        "PUT",
        &format!("/api/patients/{person}/interpreter-need"),
        Some(json!({"kind": "spoken", "language": "pl", "recorded_by": "qual34"})),
    )
    .await;
    assert_eq!(need.person_id, person);
    assert_eq!(need.language.as_deref(), Some("pl"));
    let _: Vec<UnconfirmedRequest> = call(
        &app,
        "GET",
        "/api/interpreter-requests/unconfirmed?limit=5",
        None,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_proxy_and_identity_proofing_routes_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_proxy::Revoked;
    use patient_administration_system::identity::Proofing;
    use patient_administration_system::proxy::Authority;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state);
    let person = Uuid::new_v4();
    let proxy = Uuid::new_v4();

    let granted: Authority = call(
        &app,
        "POST",
        &format!("/api/patients/{person}/proxies"),
        Some(json!({"proxy_person_id": proxy, "relationship": "daughter",
                    "basis": "patient_consent", "scopes": ["receive"],
                    "expires_at": jiff::Timestamp::now() + patient_administration_system::time::days(30),
                    "recorded_by": "Nurse A"})),
    )
    .await;
    let seen: Vec<Appointment> = call(
        &app,
        "GET",
        &format!("/api/proxy/patients/{person}/appointments?proxy_person_id={proxy}"),
        None,
    )
    .await;
    assert!(seen.is_empty());
    let revoked: Revoked = call(
        &app,
        "POST",
        &format!("/api/proxies/{}/revoke", granted.id),
        Some(json!({"revoked_by": "Nurse A"})),
    )
    .await;
    assert_eq!(revoked.id, granted.id);

    let subject = format!("sub-{}", Uuid::new_v4());
    let url = format!("/api/identity-proofings/{subject}");
    call_nothing(
        &app,
        "PUT",
        &url,
        Some(json!({"person_id": person, "method": "in_person", "proofed_by": "Nurse A"})),
    )
    .await;
    let proofing: Proofing = call(&app, "GET", &url, None).await;
    assert_eq!(proofing.person_id, person);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_outbox_admin_routes_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_admin::Replayed;
    use patient_administration_system::db::entities::{outbox_dead_letter, outbox_event};
    use patient_administration_system::db::sql::{Conn, Stmt, Table};

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let now = jiff::Timestamp::now();
    let dead = outbox_dead_letter::Model {
        id: Uuid::new_v4(),
        original_id: Uuid::new_v4(),
        event_type: "qual34.test".into(),
        payload: json!({"k": 1}),
        created_at: now,
        dead_lettered_at: now,
        retry_count: 5,
        last_error: "refused".into(),
        encounter_state: None,
        appointment_state: None,
    }
    .insert(&state.db)
    .await
    .unwrap();

    let dead_letters: Vec<outbox_dead_letter::Model> = call(
        &app,
        "GET",
        "/api/admin/outbox/dead-letters?limit=200",
        None,
    )
    .await;
    assert!(dead_letters.iter().any(|d| d.id == dead.id));

    let replayed: Replayed = call(
        &app,
        "POST",
        &format!("/api/admin/outbox/dead-letters/{}/replay", dead.id),
        None,
    )
    .await;
    assert_eq!(replayed.dead_letter_id, dead.id);

    let waiting: Vec<outbox_event::Model> =
        call(&app, "GET", "/api/admin/outbox/unpublished?limit=200", None).await;
    // The list is oldest first and other tests leave unpublished rows, so the new one may be past the page.
    assert!(waiting.len() <= 200);
    let made = state
        .db
        .one_as::<outbox_event::Model>(Stmt::new(
            "SELECT * FROM outbox_events WHERE id = $1",
            [replayed.new_outbox_id.into()],
        ))
        .await
        .unwrap()
        .expect("the replayed event is in the outbox");
    assert_eq!(made.event_type, "qual34.test");
    assert_eq!(made.retry_count, 0);
    state
        .db
        .run(Stmt::new(
            "DELETE FROM outbox_events WHERE id = $1",
            [made.id.into()],
        ))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_audit_routes_send_the_types_they_declare() {
    use patient_administration_system::db::entities::audit_log;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let person = Uuid::new_v4();
    let _: Value = call(
        &app,
        "POST",
        "/api/waitlist",
        Some(json!({"person_id": person, "target_service": "audit-qual34", "priority": "urgent"})),
    )
    .await;

    let recent: Vec<audit_log::Model> = call(&app, "GET", "/api/audit/recent?limit=20", None).await;
    assert!(!recent.is_empty());
    let local: Vec<audit_log::Model> = call(
        &app,
        "GET",
        &format!("/api/patients/{person}/audit/local"),
        None,
    )
    .await;
    assert!(local.iter().all(|r| r.entity_id == person));
    let by_entity: Vec<audit_log::Model> = call(
        &app,
        "GET",
        &format!("/api/audit/entity?entity_type=patient&entity_id={person}"),
        None,
    )
    .await;
    // Reading a person's audit is itself audited against that person, so the second read sees the first.
    assert!(by_entity.len() >= local.len());
    assert!(
        by_entity
            .iter()
            .all(|r| r.entity_id == person && r.entity_type == "patient")
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_analytics_routes_send_the_types_they_declare() {
    use patient_administration_system::analytics::{RefillReport, Report};
    use patient_administration_system::api::rest::handlers_analytics::DeprivationLoaded;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());

    let outcomes: Report = call(
        &app,
        "GET",
        "/api/analytics/appointment-outcomes?group_by=specialty",
        None,
    )
    .await;
    assert_eq!(outcomes.group_by, vec!["specialty".to_string()]);
    assert!(
        outcomes
            .cells
            .iter()
            .all(|c| c.suppressed == c.count.is_none())
    );

    let refill: RefillReport = call(
        &app,
        "GET",
        "/api/analytics/refill-rates?group_by=notice_band",
        None,
    )
    .await;
    assert!(
        refill
            .cells
            .iter()
            .all(|c| c.suppressed == c.resolved.is_none())
    );

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/analytics/deprivation-lookup?dataset=qual34%20test&loaded_by=qual34")
                .header("content-type", "text/csv")
                .body(Body::from("postcode,quintile\nZZ99 9ZZ,3\nnot a line\n"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    let envelope: ApiResponse<DeprivationLoaded> = serde_json::from_slice(&bytes).unwrap();
    let loaded = envelope.data.unwrap();
    assert_eq!((loaded.loaded, loaded.rejected), (1, 1));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_follow_up_experiment_and_facility_lists_send_the_types_they_declare() {
    use patient_administration_system::experiments::Experiment;
    use patient_administration_system::follow_up::{Policy, Task};
    use patient_administration_system::scheduling::InFacility;

    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());

    let policies: Vec<Policy> = call(&app, "GET", "/api/follow-up-policies", None).await;
    let _tasks: Vec<Task> = call(&app, "GET", "/api/follow-up-tasks/open?limit=20", None).await;
    let _experiments: Vec<Experiment> = call(&app, "GET", "/api/experiments", None).await;
    let _here: Vec<InFacility> = call(&app, "GET", "/api/facility/in-facility", None).await;
    assert!(policies.iter().all(|p| !p.service_type.is_empty()));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_slot_rtt_and_adjustment_reads_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_adjustments::{
        AdjustmentCodes, AdjustmentEnded,
    };
    use patient_administration_system::api::rest::handlers_group_sessions::CapacitySet;
    use patient_administration_system::api::rest::handlers_waitlist::{Breaching, WeeksWaiting};
    use patient_administration_system::models::schedule::Slot;
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let service = format!("svc-{}", Uuid::new_v4());
    let person = Uuid::new_v4();

    let sched = common::new_schedule_for(&state.db, &service).await;
    let free = common::free_slot(&state.db, sched.id, 30).await;
    let slot: Slot = call(&app, "GET", &format!("/api/slots/{}", free.id), None).await;
    assert_eq!(slot.id, free.id);
    let set: CapacitySet = call(
        &app,
        "PUT",
        &format!("/api/slots/{}/capacity", free.id),
        Some(json!({"capacity": 4, "set_by": "Clinic lead"})),
    )
    .await;
    assert_eq!((set.slot_id, set.capacity), (free.id, 4));

    let pathway: RTTPathway = call(
        &app,
        "POST",
        "/api/rtt/start",
        Some(json!({"person_id": person, "target_service": service})),
    )
    .await;
    let weeks: WeeksWaiting = call(
        &app,
        "GET",
        &format!("/api/rtt/{}/weeks-waiting", pathway.id),
        None,
    )
    .await;
    assert_eq!((weeks.pathway_id, weeks.weeks_waiting), (pathway.id, 0));
    let breaching: Breaching = call(
        &app,
        "GET",
        &format!("/api/rtt/{}/breaching", pathway.id),
        None,
    )
    .await;
    assert_eq!(
        (breaching.pathway_id, breaching.breaching),
        (pathway.id, false)
    );

    let codes: AdjustmentCodes = call(&app, "GET", "/api/reasonable-adjustments/codes", None).await;
    assert!(codes.codes.iter().any(|c| c.code == "large_print"));
    let adjustment: patient_administration_system::adjustments::Adjustment = call(
        &app,
        "POST",
        &format!("/api/patients/{person}/reasonable-adjustments"),
        Some(json!({"code": "large_print", "recorded_by": "Nurse A"})),
    )
    .await;
    let ended: AdjustmentEnded = call(
        &app,
        "POST",
        &format!("/api/reasonable-adjustments/{}/end", adjustment.id),
        Some(json!({"ended_by": "Nurse B"})),
    )
    .await;
    assert_eq!((ended.id, ended.status.as_str()), (adjustment.id, "ended"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_lead_time_priority_target_and_attendee_routes_send_the_types_they_declare() {
    use patient_administration_system::api::rest::handlers_clinical_priority::PrioritySet;
    use patient_administration_system::api::rest::handlers_follow_up_delay::FollowUpTargetSet;
    use patient_administration_system::clinical_priority::OverdueReview;
    use patient_administration_system::group_sessions::Session;
    use patient_administration_system::waits::LeadTime;
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let service = format!("svc-{}", Uuid::new_v4());
    let entry: WaitlistEntry = call(
        &app,
        "POST",
        "/api/waitlist",
        Some(
            json!({"person_id": Uuid::new_v4(), "target_service": service, "priority": "routine"}),
        ),
    )
    .await;

    let set: PrioritySet = call(
        &app,
        "PUT",
        &format!("/api/waitlist/{}/clinical-priority", entry.id),
        Some(json!({"clinical_priority": "P2", "review_by": "2099-01-31", "set_by": "Dr A"})),
    )
    .await;
    assert_eq!((set.id, set.clinical_priority.as_str()), (entry.id, "P2"));
    let target: FollowUpTargetSet = call(
        &app,
        "PUT",
        &format!("/api/waitlist/{}/follow-up-target", entry.id),
        Some(json!({"target_date": "2099-02-28", "set_by": "Dr A"})),
    )
    .await;
    assert_eq!(target.id, entry.id);
    assert_eq!(target.follow_up_target.to_string(), "2099-02-28");
    let _: Vec<OverdueReview> =
        call(&app, "GET", "/api/clinical-priority-reviews/overdue", None).await;

    let sched = common::new_schedule_for(&state.db, &service).await;
    let slot = common::free_slot(&state.db, sched.id, 40).await;
    let booked: Appointment = call(
        &app,
        "POST",
        &format!("/api/waitlist/{}/book", entry.id),
        Some(json!({"slot_id": slot.id})),
    )
    .await;
    let lead: LeadTime = call(
        &app,
        "GET",
        &format!("/api/appointments/{}/lead-time", booked.id),
        None,
    )
    .await;
    assert_eq!(lead.appointment_id, booked.id);
    let session: Session = call(
        &app,
        "GET",
        &format!("/api/slots/{}/attendees", slot.id),
        None,
    )
    .await;
    assert_eq!((session.slot_id, session.booked), (slot.id, 1));
    assert_eq!(session.attendees[0].appointment_id, booked.id);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_tolerance_report_and_review_routes_send_the_fields_they_declare() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let app = router(state.clone());
    let data = |bytes: Vec<u8>| serde_json::from_slice::<Value>(&bytes).unwrap()["data"].clone();

    let settings = data(send(&app, "GET", "/api/tolerances", None).await);
    let first = settings
        .as_array()
        .and_then(|a| a.first())
        .expect("the built-in settings");
    assert_fields_match_schema("ToleranceSetting", first);
    let evaluation = data(send(&app, "POST", "/api/tolerances/evaluate", None).await);
    assert_fields_match_schema("ToleranceEvaluation", &evaluation);

    let report = data(send(&app, "GET", "/api/reports/clinic-activity", None).await);
    assert_fields_match_schema("ClinicActivityReport", &report);
    assert_fields_match_schema("ClinicActivityStats", &report["lead_time_days"]);
    for row in report["rows"].as_array().unwrap() {
        assert_fields_match_schema("ClinicActivityRow", row);
    }

    let delay = data(send(&app, "GET", "/api/reports/follow-up-delay", None).await);
    assert_fields_match_schema("DelayReport", &delay);
    let health = data(send(&app, "GET", "/api/health", None).await);
    assert_fields_match_schema("Health", &health);
    assert_fields_match_schema("OutboxState", &health["outbox"]);
    let _: Vec<patient_administration_system::communication::ladder::OpenCall> =
        call(&app, "GET", "/api/staff-call-tasks/open", None).await;
    let due = data(send(&app, "GET", "/api/communication-needs/due-review", None).await);
    for row in due.as_array().unwrap() {
        assert_fields_match_schema("DueReview", row);
    }
}
