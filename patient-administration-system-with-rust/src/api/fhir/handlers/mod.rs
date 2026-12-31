//! FHIR R5 HTTP handlers.
//!
//! `/fhir/Patient/*` and `/fhir/Practitioner/*` translate between R5 and
//! `person-service` / `worker-service` (FR-285). Encounter, Appointment, Coverage, Schedule, Slot and Location are read from the PAS-owned
//! tables and wrapped as FHIR; Schedule and Slot can also be written. `POST /fhir/Encounter` and
//! `POST /fhir/Appointment` are intentionally not exposed (`503` with a `not-supported` OperationOutcome that
//! names the REST endpoint to use). `POST /fhir` writes a `transaction` or `batch` Bundle, and that is how FHIR books an Appointment or admits an Encounter.

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use serde_json::Value;
use uuid::Uuid;

use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::db::repositories::admission::AdmissionRepository;
use crate::upstream::{PersonClient, PersonCreate, WorkerClient, WorkerCreate};

use super::operation_outcome::{self, OperationOutcome};

type FhirResult = Result<Json<Value>, (StatusCode, Json<OperationOutcome>)>;

/// A resource wrapped as FHIR (`wrap_fhir`); one that cannot be serialized is a logged `500`.
fn fhir_of<T: serde::Serialize>(kind: &str, value: T) -> FhirResult {
    match serde_json::to_value(value) {
        Ok(v) => Ok(Json(wrap_fhir(kind, v))),
        Err(e) => Err(error_to_response(Error::internal(format!(
            "response could not be serialized: {e}"
        )))),
    }
}

/// Map any [`Error`] to a status + OperationOutcome. Text from the database or another service stays in the log, under a
/// reference the caller gets (NFR-18).
fn error_to_response(err: impl Into<Error>) -> (StatusCode, Json<OperationOutcome>) {
    let err = crate::db::sql::or_unknown_record(err.into());
    let (status, code) = match &err {
        Error::NotFound(_) => (StatusCode::NOT_FOUND, "not-found"),
        Error::Validation(_) | Error::Fhir(_) => (StatusCode::BAD_REQUEST, "invalid"),
        Error::InvalidStateTransition(_) | Error::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
        Error::Upstream(_) => (StatusCode::SERVICE_UNAVAILABLE, "transient"),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "exception"),
    };
    (
        status,
        Json(operation_outcome::error(code, err.client_message())),
    )
}

fn need_person_client(state: &AppState) -> Result<&dyn PersonClient, Error> {
    state
        .person_client
        .as_deref()
        .ok_or_else(|| Error::upstream("PERSON_SERVICE_URL unset; FHIR Patient proxy disabled"))
}

fn need_worker_client(state: &AppState) -> Result<&dyn WorkerClient, Error> {
    state.worker_client.as_deref().ok_or_else(|| {
        Error::upstream("WORKER_SERVICE_URL unset; FHIR Practitioner proxy disabled")
    })
}

// ─── PAS-owned FHIR reads ───────────────────────────────────────────────
//
// Appointment, Encounter, Slot and Schedule are mapped to R5 in `api/fhir/r5.rs` (QUAL-39). Coverage and
// Location still return the stored row with a `resourceType` added; checking them is the rest of QUAL-39.
// The R4 form Wales uses is `api/fhir/r4.rs`.

use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::bed::BedRepository;
use crate::db::repositories::coverage::CoverageRepository;
use crate::db::repositories::encounter::EncounterRepository;
use crate::db::repositories::schedule::ScheduleRepository;
use crate::db::repositories::slot::SlotRepository;

// ─── Write surface ──────────────────────────────────────────────────────
//
// FHIR Schedule + Slot create/update/delete write the PAS-owned `schedules`
// / `slots` tables, each with its audit row and outbox event in the same
// transaction (FR-204). Bundle POST refuses Patient and
// Practitioner entries under Decision #4 (those must go through
// person-service / worker-service directly) and writes the rest; see
// `bundle.rs`. `POST /fhir/Encounter` and `POST /fhir/Appointment` do not
// exist: a booking or an admission comes in a Bundle or through REST.

use crate::models::coverage::{Coverage, CoverageKind, CoverageStatus};
use crate::models::schedule::{Schedule, ScheduleOwner, Slot, SlotStatus};

mod bundle;
mod identity;
mod people;
mod reads;
mod schedules;
pub use bundle::*;
pub use people::*;
pub use reads::*;
pub use schedules::*;

// ── Schedule writes ──────────────────────────────────────────────────────

// ── Slot writes ──────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_schedule_owner_accepts_fhir_actor_practitioner() {
        let id = Uuid::new_v4();
        let body = json!({
            "actor": [{ "reference": format!("Practitioner/{id}") }]
        });
        match parse_schedule_owner(&body).unwrap() {
            ScheduleOwner::Practitioner(got) => assert_eq!(got, id),
            other => panic!("expected Practitioner, got {other:?}"),
        }
    }

    #[test]
    fn parse_schedule_owner_accepts_fhir_actor_location_as_bed() {
        let id = Uuid::new_v4();
        let body = json!({
            "actor": [{ "reference": format!("Location/{id}") }]
        });
        match parse_schedule_owner(&body).unwrap() {
            ScheduleOwner::Bed(got) => assert_eq!(got, id),
            other => panic!("expected Bed (mapped from Location), got {other:?}"),
        }
    }

    #[test]
    fn parse_schedule_owner_accepts_pas_native_shape() {
        let id = Uuid::new_v4();
        let body = json!({ "owner": { "kind": "Room", "id": id.to_string() } });
        match parse_schedule_owner(&body).unwrap() {
            ScheduleOwner::Room(got) => assert_eq!(got, id),
            other => panic!("expected Room, got {other:?}"),
        }
    }

    #[test]
    fn parse_schedule_owner_rejects_missing() {
        let err = parse_schedule_owner(&json!({})).unwrap_err();
        assert!(matches!(err, Error::Validation(_)));
    }

    #[test]
    fn parse_schedule_owner_rejects_unknown_kind() {
        let id = Uuid::new_v4();
        let body = json!({ "actor": [{ "reference": format!("Organization/{id}") }] });
        let err = parse_schedule_owner(&body).unwrap_err();
        assert!(matches!(err, Error::Validation(_)));
    }

    #[test]
    fn parse_service_type_prefers_pas_native_then_fhir_then_default() {
        assert_eq!(
            parse_service_type(&json!({ "service_type": "cardiology" })),
            "cardiology"
        );
        assert_eq!(
            parse_service_type(&json!({
                "serviceType": [{ "concept": { "coding": [{ "code": "PHYS" }] } }]
            })),
            "PHYS"
        );
        assert_eq!(parse_service_type(&json!({})), "general");
    }

    #[test]
    fn parse_slot_status_maps_fhir_strings() {
        assert_eq!(
            parse_slot_status(&json!({ "status": "free" })).unwrap(),
            Some(SlotStatus::Free)
        );
        assert_eq!(
            parse_slot_status(&json!({ "status": "busy" })).unwrap(),
            Some(SlotStatus::Busy)
        );
        assert_eq!(
            parse_slot_status(&json!({ "status": "busy-unavailable" })).unwrap(),
            Some(SlotStatus::BlockedOut)
        );
        assert!(parse_slot_status(&json!({})).unwrap().is_none());
        assert!(parse_slot_status(&json!({ "status": "garbage" })).is_err());
    }

    #[test]
    fn parse_schedule_ref_accepts_both_shapes() {
        let id = Uuid::new_v4();
        assert_eq!(
            parse_schedule_ref(&json!({ "schedule_id": id.to_string() })).unwrap(),
            id
        );
        assert_eq!(
            parse_schedule_ref(&json!({
                "schedule": { "reference": format!("Schedule/{id}") }
            }))
            .unwrap(),
            id
        );
    }

    #[test]
    fn parse_schedule_ref_rejects_bad_prefix() {
        let id = Uuid::new_v4();
        let err = parse_schedule_ref(&json!({
            "schedule": { "reference": format!("Provenance/{id}") }
        }))
        .unwrap_err();
        assert!(matches!(err, Error::Validation(_)));
    }

    #[test]
    fn parse_dt_round_trips_rfc3339() {
        let v = json!({ "start": "2026-06-01T09:00:00Z" });
        let got = parse_dt(&v, "start").unwrap();
        assert_eq!(got.strftime("%Y%m%d%H%M%S").to_string(), "20260601090000");
    }

    /// NFR-42.
    #[test]
    fn parse_dt_takes_now_as_the_instant_of_receipt() {
        let at: jiff::Timestamp = "2026-06-01T09:00:00Z".parse().unwrap();
        crate::entry_time::with_received(at, || {
            assert_eq!(parse_dt(&json!({ "start": "now" }), "start").unwrap(), at);
        });
    }

    #[test]
    fn parse_dt_rejects_garbage() {
        let v = json!({ "start": "not a date" });
        assert!(parse_dt(&v, "start").is_err());
    }

    struct BadSerialize;
    impl serde::Serialize for BadSerialize {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("cannot serialize"))
        }
    }

    #[tokio::test]
    async fn fhir_people_reads_and_helpers_cover_crud_and_error_branches() {
        use crate::upstream::{StubPersonClient, StubWorkerClient};
        use std::sync::Arc;

        // Helper error branches in mod.rs and reads.rs.
        assert_eq!(
            fhir_of("Schedule", BadSerialize).unwrap_err().0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            error_to_response(Error::conflict("dup")).0,
            StatusCode::CONFLICT
        );
        assert_eq!(reads::wrap_fhir("Patient", Value::Null), Value::Null);

        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let state = AppState::new(
            pool,
            Arc::new(crate::streaming::InMemoryEventPublisher::new()),
        )
        .with_person_client(Arc::new(StubPersonClient::new()))
        .with_worker_client(Arc::new(StubWorkerClient::new()));
        let headers = HeaderMap::new();

        // people.rs: Patient create -> get -> update -> delete, Practitioner create -> get -> update -> delete.
        let created_p = create_patient(
            State(state.clone()),
            headers.clone(),
            Json(json!({"resourceType": "Patient", "name": [{"family": "Davies", "given": ["Morgan"]}]})),
        )
        .await
        .expect("create patient");
        let pid: Uuid = created_p.0["id"].as_str().unwrap().parse().unwrap();
        let got_p = get_patient(State(state.clone()), Path(pid), headers.clone())
            .await
            .expect("get patient");
        assert_eq!(got_p.0["resourceType"], "Patient");
        for query in [
            vec![("_count", "0")],
            vec![("_count", "501")],
            vec![("_count", "1"), ("_count", "2")],
            vec![("name", "private")],
        ] {
            let pairs = query
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
            let (status, outcome) = list_patients(
                State(state.clone()),
                headers.clone(),
                axum::extract::Query(pairs),
            )
            .await
            .unwrap_err();
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(
                !serde_json::to_string(&outcome.0)
                    .unwrap()
                    .contains("private")
            );
        }
        let upd_p = update_patient(
            State(state.clone()),
            Path(pid),
            headers.clone(),
            Json(json!({"resourceType": "Patient", "name": [{"family": "Evans", "given": ["Morgan"]}]})),
        )
        .await
        .expect("update patient");
        assert_eq!(upd_p.0["id"], pid.to_string());
        // The pool is closed, so nobody can say whether they are in a bed: refused, and still there (FR-287).
        let (status, _) = delete_patient(State(state.clone()), Path(pid), headers.clone())
            .await
            .unwrap_err();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        let kept = get_patient(State(state.clone()), Path(pid), headers.clone())
            .await
            .expect("not deleted");
        assert_eq!(kept.0["id"], pid.to_string());

        let created_w = create_practitioner(
            State(state.clone()),
            headers.clone(),
            Json(json!({"resourceType": "Practitioner", "name": [{"family": "Jones", "given": ["Morgan"]}]})),
        )
        .await
        .expect("create practitioner");
        let wid: Uuid = created_w.0["id"].as_str().unwrap().parse().unwrap();
        let got_w = get_practitioner(State(state.clone()), Path(wid), headers.clone())
            .await
            .expect("get practitioner");
        assert_eq!(got_w.0["resourceType"], "Practitioner");
        let upd_w = update_practitioner(
            State(state.clone()),
            Path(wid),
            headers.clone(),
            Json(json!({"resourceType": "Practitioner", "name": [{"family": "Price", "given": ["Morgan"]}]})),
        )
        .await
        .expect("update practitioner");
        assert_eq!(upd_w.0["id"], wid.to_string());
        assert_eq!(
            delete_practitioner(State(state.clone()), Path(wid), headers.clone())
                .await
                .expect("delete practitioner"),
            StatusCode::NO_CONTENT
        );

        // reads.rs: DB error branches across all 6 single-resource reads + invalid Flag status + Subscription error.
        let id = Uuid::new_v4();
        assert!(get_encounter(State(state.clone()), Path(id)).await.is_err());
        assert!(
            get_appointment(State(state.clone()), Path(id))
                .await
                .is_err()
        );
        assert!(get_coverage(State(state.clone()), Path(id)).await.is_err());
        assert!(get_schedule(State(state.clone()), Path(id)).await.is_err());
        assert!(get_slot(State(state.clone()), Path(id)).await.is_err());
        assert!(get_location(State(state.clone()), Path(id)).await.is_err());
        assert!(search_subscriptions(State(state.clone())).await.is_err());
        let q = vec![
            ("patient".to_string(), format!("Patient/{id}")),
            ("status".to_string(), "invalid".to_string()),
        ];
        assert_eq!(
            search_flags(State(state), headers, axum::extract::Query(q))
                .await
                .unwrap_err()
                .0,
            StatusCode::BAD_REQUEST
        );
    }
}
