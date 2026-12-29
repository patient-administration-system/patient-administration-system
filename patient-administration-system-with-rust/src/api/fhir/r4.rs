//! FHIR R4 reads (`Appointment`, `Encounter` and `ServiceRequest`) backed by a named profile registry (NEW-1, QUAL-40
//! finding 8, NFR-26).
//!
//! The PAS FHIR endpoint speaks R5; these live under `/fhir/r4/` alongside IHE Scheduling (NEW-10), answer with
//! `application/fhir+json; fhirVersion=4.0`, and are mapped here from the same stored rows. `PAS_FHIR_R4_PROFILE`
//! selects the profile (`base`, `wales`, `uk-core`, `us-core`; default `wales` for FR-194). Adding a national or
//! regional profile adds one entry in [`PROFILES`] without touching the core mapper or router.

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use patient_administration_system_domain::jsonx::set as json_set;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::encounter::EncounterRepository;
use crate::models::appointment::{Appointment, AppointmentStatus};
use crate::models::encounter::{Encounter, EncounterClass, EncounterStatus};
use crate::referrals::{Referral, ReferralStatus};

const CONTENT_TYPE: &str = "application/fhir+json; fhirVersion=4.0";
const ACT_CODE: &str = "http://terminology.hl7.org/CodeSystem/v3-ActCode";
/// Where a referral's own reference number is namespaced. It is the PAS's, not a national system.
pub const REFERENCE_SYSTEM: &str = "urn:patient-administration-system:referral-reference";
/// Environment variable selecting the active FHIR R4 profile (`base`, `wales`, `uk-core`, `us-core`).
pub const PROFILE_ENV: &str = "PAS_FHIR_R4_PROFILE";

/// A named FHIR R4 profile mapping for `Appointment`, `Encounter` and `ServiceRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct R4Profile {
    pub id: &'static str,
    pub label: &'static str,
    pub appointment: Option<&'static str>,
    pub encounter: Option<&'static str>,
    pub service_request: Option<&'static str>,
}

/// Base FHIR R4 with no national `meta.profile`.
pub const BASE_PROFILE: R4Profile = R4Profile {
    id: "base",
    label: "FHIR R4 base",
    appointment: None,
    encounter: None,
    service_request: None,
};

/// Wales R4 (`fhir.r4.wales`, FR-194).
pub const WALES_PROFILE: R4Profile = R4Profile {
    id: "wales",
    label: "Wales R4",
    appointment: Some("https://fhir.nhs.wales/StructureDefinition/DataStandardsWales-Appointment"),
    encounter: Some("https://fhir.nhs.wales/StructureDefinition/DataStandardsWales-Encounter"),
    service_request: Some(
        "https://fhir.nhs.wales/StructureDefinition/DataStandardsWales-ServiceRequest",
    ),
};

/// UK Core R4.
pub const UK_CORE_PROFILE: R4Profile = R4Profile {
    id: "uk-core",
    label: "UK Core R4",
    appointment: Some("https://fhir.hl7.org.uk/StructureDefinition/UKCore-Appointment"),
    encounter: Some("https://fhir.hl7.org.uk/StructureDefinition/UKCore-Encounter"),
    service_request: Some("https://fhir.hl7.org.uk/StructureDefinition/UKCore-ServiceRequest"),
};

/// US Core R4 (US Core defines no Appointment profile).
pub const US_CORE_PROFILE: R4Profile = R4Profile {
    id: "us-core",
    label: "US Core R4",
    appointment: None,
    encounter: Some("http://hl7.org/fhir/us/core/StructureDefinition/us-core-encounter"),
    service_request: Some("http://hl7.org/fhir/us/core/StructureDefinition/us-core-servicerequest"),
};

/// Registered FHIR R4 profiles. Add a regional profile here without changing the core mapper.
pub const PROFILES: &[R4Profile] = &[
    BASE_PROFILE,
    WALES_PROFILE,
    UK_CORE_PROFILE,
    US_CORE_PROFILE,
];

/// Look up a registered R4 profile by id (case-insensitive, trimmed).
pub fn profile_by_id(id: &str) -> Option<&'static R4Profile> {
    let key = id.trim();
    PROFILES.iter().find(|p| p.id.eq_ignore_ascii_case(key))
}

/// The active R4 profile from `PAS_FHIR_R4_PROFILE` (default: `wales` per FR-194).
pub fn active_profile() -> crate::Result<&'static R4Profile> {
    match crate::config::env::text(PROFILE_ENV) {
        None => Ok(&WALES_PROFILE),
        Some(raw) => profile_by_id(&raw).ok_or_else(|| {
            let names: Vec<&str> = PROFILES.iter().map(|p| p.id).collect();
            crate::Error::config(format!(
                "{PROFILE_ENV}={raw:?} must be one of {}",
                names.join(", ")
            ))
        }),
    }
}

fn attach_profile(resource: &mut Value, profile_url: Option<&str>) {
    if let Some(url) = profile_url {
        json_set(resource, "meta", json!({ "profile": [url] }));
    }
}

fn respond(status: StatusCode, body: &Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, CONTENT_TYPE)],
        body.to_string(),
    )
        .into_response()
}

fn not_found(what: &str, id: Uuid) -> Response {
    respond(
        StatusCode::NOT_FOUND,
        &json!({
            "resourceType": "OperationOutcome",
            "issue": [{ "severity": "error", "code": "not-found", "diagnostics": format!("{what}/{id} not found") }],
        }),
    )
}

fn failed(e: &crate::Error) -> Response {
    tracing::error!(error = %e, "R4 read failed");
    respond(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({
            "resourceType": "OperationOutcome",
            "issue": [{ "severity": "fatal", "code": "exception", "diagnostics": "the resource could not be read" }],
        }),
    )
}

fn appointment_status(s: AppointmentStatus) -> &'static str {
    match s {
        AppointmentStatus::Proposed => "proposed",
        AppointmentStatus::Booked => "booked",
        AppointmentStatus::Arrived => "arrived",
        AppointmentStatus::Fulfilled => "fulfilled",
        AppointmentStatus::Cancelled => "cancelled",
        AppointmentStatus::NoShow => "noshow",
    }
}

/// An appointment as an R4 `Appointment` under the given profile.
pub fn appointment_for(a: &Appointment, profile: &R4Profile) -> Value {
    let mut participants = vec![json!({
        "actor": { "reference": format!("Patient/{}", a.person_id) },
        "status": "accepted",
    })];
    if let Some(w) = a.worker_id {
        participants.push(json!({
            "actor": { "reference": format!("Practitioner/{w}") },
            "status": "accepted",
        }));
    }
    let mut r = json!({
        "resourceType": "Appointment",
        "id": a.id,
        "status": appointment_status(a.status),
        "start": a.start_datetime,
        "end": a.end_datetime,
        "created": a.created_at,
        "participant": participants,
    });
    attach_profile(&mut r, profile.appointment);
    if let Some(slot) = a.slot_id {
        json_set(
            &mut r,
            "slot",
            json!([{ "reference": format!("Slot/{slot}") }]),
        );
    }
    if let Some(reason) = a.reason.as_deref().filter(|t| !t.trim().is_empty()) {
        json_set(&mut r, "description", json!(reason));
    }
    if a.status == AppointmentStatus::Cancelled
        && let Some(why) = a
            .cancellation_reason
            .as_ref()
            .and_then(|c| serde_json::to_value(c).ok())
            .and_then(|v| v.as_str().map(str::to_string))
    {
        json_set(&mut r, "cancelationReason", json!({ "text": why }));
    }
    r
}

/// An appointment as a Wales R4 `Appointment`.
pub fn appointment(a: &Appointment) -> Value {
    appointment_for(a, &WALES_PROFILE)
}

fn encounter_status(s: EncounterStatus) -> &'static str {
    match s {
        EncounterStatus::Planned => "planned",
        EncounterStatus::Arrived => "arrived",
        EncounterStatus::InProgress => "in-progress",
        EncounterStatus::OnLeave => "onleave",
        EncounterStatus::Finished => "finished",
        EncounterStatus::Cancelled => "cancelled",
    }
}

/// The `v3-ActCode` of an encounter class: ambulatory, inpatient, emergency, short stay, home health, virtual.
fn encounter_class(c: EncounterClass) -> (&'static str, &'static str) {
    match c {
        EncounterClass::Outpatient => ("AMB", "ambulatory"),
        EncounterClass::Inpatient => ("IMP", "inpatient encounter"),
        EncounterClass::Emergency => ("EMER", "emergency"),
        EncounterClass::DayCase => ("SS", "short stay"),
        EncounterClass::HomeCare => ("HH", "home health"),
        EncounterClass::Virtual => ("VR", "virtual"),
    }
}

/// An encounter as an R4 `Encounter` under the given profile.
pub fn encounter_for(e: &Encounter, profile: &R4Profile) -> Value {
    let (code, display) = encounter_class(e.class);
    let mut period = json!({ "start": e.period_start });
    if let Some(end) = e.period_end {
        json_set(&mut period, "end", json!(end));
    }
    let mut r = json!({
        "resourceType": "Encounter",
        "id": e.id,
        "status": encounter_status(e.status),
        "class": { "system": ACT_CODE, "code": code, "display": display },
        "subject": { "reference": format!("Patient/{}", e.person_id) },
        "period": period,
    });
    attach_profile(&mut r, profile.encounter);
    if let Some(w) = e.worker_id {
        json_set(
            &mut r,
            "participant",
            json!([{ "individual": { "reference": format!("Practitioner/{w}") } }]),
        );
    }
    if let Some(reason) = e.reason.as_deref().filter(|t| !t.trim().is_empty()) {
        json_set(&mut r, "reasonCode", json!([{ "text": reason }]));
    }
    r
}

/// An encounter as a Wales R4 `Encounter`.
pub fn encounter(e: &Encounter) -> Value {
    encounter_for(e, &WALES_PROFILE)
}

fn request_status(referral_status: ReferralStatus) -> &'static str {
    match referral_status {
        ReferralStatus::Closed | ReferralStatus::ReturnedWithAdvice => "completed",
        ReferralStatus::Redirected => "revoked",
        _ => "active",
    }
}

/// A referral as an R4 `ServiceRequest` under the given profile.
pub fn service_request_for(r: &Referral, profile: &R4Profile) -> Value {
    let mut out = json!({
        "resourceType": "ServiceRequest",
        "id": r.id,
        "status": request_status(r.status),
        "intent": "order",
        "subject": { "reference": format!("Patient/{}", r.person_id) },
        "authoredOn": r.received_at,
        "code": { "text": r.target_service },
    });
    attach_profile(&mut out, profile.service_request);
    if let Some(reference) = r.external_ref.as_deref().filter(|t| !t.trim().is_empty()) {
        json_set(
            &mut out,
            "identifier",
            json!([{ "system": REFERENCE_SYSTEM, "value": reference }]),
        );
    }
    if let Some(w) = r.referring_worker_id {
        json_set(
            &mut out,
            "requester",
            json!({ "reference": format!("Practitioner/{w}") }),
        );
    }
    if let Some(reason) = r.reason.as_deref().filter(|t| !t.trim().is_empty()) {
        json_set(&mut out, "reasonCode", json!([{ "text": reason }]));
    }
    out
}

/// A referral as a Wales R4 `ServiceRequest`.
pub fn service_request(r: &Referral) -> Value {
    service_request_for(r, &WALES_PROFILE)
}

macro_rules! read_handler {
    ($name:ident, $path:literal, $summary:literal, $kind:literal, |$state:ident, $id:ident| $load:expr, $map:expr) => {
        #[utoipa::path(
            get,
            path = $path,
            tag = "FHIR",
            summary = $summary,
            params(("id" = String, Path, description = "Path parameter `id`")),
            responses(
                (status = 200, description = "FHIR R4 resource (`application/fhir+json; fhirVersion=4.0`)"),
                (status = "4XX", description = "Error; an OperationOutcome"),
                (status = "5XX", description = "Server error; an OperationOutcome"),
            )
        )]
        pub async fn $name(
            State($state): State<AppState>,
            Path($id): Path<Uuid>,
            _headers: HeaderMap,
        ) -> Response {
            let profile = match active_profile() {
                Ok(p) => p,
                Err(e) => return failed(&e),
            };
            match $load.await {
                Ok(Some(found)) => respond(StatusCode::OK, &$map(&found, profile)),
                Ok(None) => not_found($kind, $id),
                Err(e) => failed(&e),
            }
        }
    };
}

read_handler!(
    get_appointment,
    "/fhir/r4/Appointment/{id}",
    "Get an appointment (FHIR R4, configured via PAS_FHIR_R4_PROFILE)",
    "Appointment",
    |state, id| AppointmentRepository::find_by_id(&state.db, id),
    appointment_for
);
read_handler!(
    get_encounter,
    "/fhir/r4/Encounter/{id}",
    "Get an encounter (FHIR R4, configured via PAS_FHIR_R4_PROFILE)",
    "Encounter",
    |state, id| EncounterRepository::find_by_id(&state.db, id),
    encounter_for
);
read_handler!(
    get_service_request,
    "/fhir/r4/ServiceRequest/{id}",
    "Get a referral as a ServiceRequest (FHIR R4, configured via PAS_FHIR_R4_PROFILE)",
    "ServiceRequest",
    |state, id| referral(&state, id),
    service_request_for
);

async fn referral(state: &AppState, id: Uuid) -> crate::Result<Option<Referral>> {
    match state.referrals.get(id).await {
        Ok(r) => Ok(Some(r)),
        Err(crate::Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;

    #[test]
    fn an_appointment_maps_status_participants_and_slot() {
        let mut a = Appointment::new(Uuid::new_v4(), Timestamp::now(), Timestamp::now());
        a.status = AppointmentStatus::NoShow;
        a.slot_id = Some(Uuid::new_v4());
        a.worker_id = Some(Uuid::new_v4());
        let r = appointment(&a);
        assert_eq!(r["status"], "noshow");
        assert_eq!(r["participant"].as_array().unwrap().len(), 2);
        assert_eq!(r["participant"][0]["status"], "accepted");
        assert!(
            r["slot"][0]["reference"]
                .as_str()
                .unwrap()
                .starts_with("Slot/")
        );
        assert!(
            r["meta"]["profile"][0]
                .as_str()
                .unwrap()
                .ends_with("DataStandardsWales-Appointment")
        );
    }

    #[test]
    fn an_encounter_class_is_a_v3_act_code_and_status_is_hyphenated() {
        let mut e = Encounter::new(Uuid::new_v4(), EncounterClass::DayCase);
        e.status = EncounterStatus::InProgress;
        let r = encounter(&e);
        assert_eq!(r["status"], "in-progress");
        assert_eq!(r["class"]["code"], "SS");
        assert_eq!(r["class"]["system"], ACT_CODE);
    }

    #[test]
    fn a_referral_ends_as_completed_or_revoked_and_is_otherwise_active() {
        for (s, want) in [
            ("received", "active"),
            ("waitlisted", "active"),
            ("booked", "active"),
            ("closed", "completed"),
            ("returned_with_advice", "completed"),
            ("redirected", "revoked"),
        ] {
            assert_eq!(request_status(s.parse().unwrap()), want, "{s}");
        }
        // Every status has a row above.
        assert_eq!(ReferralStatus::ALL.len(), 6);
    }

    #[test]
    fn every_appointment_status_and_a_cancellation_reason_map() {
        use crate::models::appointment::CancellationReason;
        for (s, want) in [
            (AppointmentStatus::Proposed, "proposed"),
            (AppointmentStatus::Booked, "booked"),
            (AppointmentStatus::Arrived, "arrived"),
            (AppointmentStatus::Fulfilled, "fulfilled"),
            (AppointmentStatus::Cancelled, "cancelled"),
        ] {
            let mut a = Appointment::new(Uuid::new_v4(), Timestamp::now(), Timestamp::now());
            a.status = s;
            assert_eq!(appointment(&a)["status"], want);
        }
        let mut a = Appointment::new(Uuid::new_v4(), Timestamp::now(), Timestamp::now());
        a.status = AppointmentStatus::Cancelled;
        a.cancellation_reason = Some(CancellationReason::ProviderRequest);
        a.reason = Some("knee".into());
        let v = appointment(&a);
        assert!(v["cancelationReason"]["text"].is_string());
        assert_eq!(v["description"], "knee");
        a.reason = Some(" ".into());
        assert!(appointment(&a).get("description").is_none());
        a.status = AppointmentStatus::Booked;
        assert!(appointment(&a).get("cancelationReason").is_none());
    }

    #[test]
    fn every_encounter_status_and_class_maps_and_optional_parts_appear() {
        for (s, want) in [
            (EncounterStatus::Planned, "planned"),
            (EncounterStatus::Arrived, "arrived"),
            (EncounterStatus::OnLeave, "onleave"),
            (EncounterStatus::Finished, "finished"),
            (EncounterStatus::Cancelled, "cancelled"),
        ] {
            assert_eq!(encounter_status(s), want);
        }
        for (c, code) in [
            (EncounterClass::Outpatient, "AMB"),
            (EncounterClass::Inpatient, "IMP"),
            (EncounterClass::Emergency, "EMER"),
            (EncounterClass::HomeCare, "HH"),
            (EncounterClass::Virtual, "VR"),
        ] {
            assert_eq!(encounter_class(c).0, code);
        }
        let mut e = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
        e.period_end = Some(Timestamp::now());
        e.worker_id = Some(Uuid::new_v4());
        e.reason = Some("chest pain".into());
        let v = encounter(&e);
        assert!(v["period"]["end"].is_string());
        assert!(
            v["participant"][0]["individual"]["reference"]
                .as_str()
                .unwrap()
                .starts_with("Practitioner/")
        );
        assert_eq!(v["reasonCode"][0]["text"], "chest pain");
    }

    #[test]
    fn a_referral_maps_to_a_service_request_with_its_optional_parts() {
        use crate::referrals::ReferralSource;
        let mut r = Referral {
            id: Uuid::new_v4(),
            person_id: Uuid::new_v4(),
            source: ReferralSource::Gp,
            external_ref: None,
            target_service: "cardiology".into(),
            reason: None,
            referring_worker_id: None,
            status: ReferralStatus::Received,
            received_at: Timestamp::now(),
            appointment_id: None,
            triaged_by: None,
            triaged_at: None,
            redirected_to_service: None,
            redirected_referral_id: None,
            updated_at: Timestamp::now(),
        };
        let bare = service_request(&r);
        assert_eq!(bare["status"], "active");
        assert_eq!(bare["code"]["text"], "cardiology");
        for key in ["identifier", "requester", "reasonCode"] {
            assert!(bare.get(key).is_none(), "{key}");
        }
        r.external_ref = Some("REF-1".into());
        r.referring_worker_id = Some(Uuid::new_v4());
        r.reason = Some("palpitations".into());
        let full = service_request(&r);
        assert_eq!(full["identifier"][0]["system"], REFERENCE_SYSTEM);
        assert_eq!(full["identifier"][0]["value"], "REF-1");
        assert!(
            full["requester"]["reference"]
                .as_str()
                .unwrap()
                .starts_with("Practitioner/")
        );
        assert_eq!(full["reasonCode"][0]["text"], "palpitations");
        r.external_ref = Some("  ".into());
        assert!(service_request(&r).get("identifier").is_none());
    }

    #[test]
    fn an_unknown_resource_is_an_operation_outcome_with_the_fhir_content_type() {
        let id = Uuid::new_v4();
        let r = not_found("Appointment", id);
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert_eq!(r.headers()[header::CONTENT_TYPE], CONTENT_TYPE);
        let r = failed(&crate::Error::internal("boom"));
        assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn r4_profile_registry_supports_base_and_regional_profiles_and_refuses_unknown() {
        let a = Appointment::new(Uuid::new_v4(), Timestamp::now(), Timestamp::now());
        let e = Encounter::new(Uuid::new_v4(), EncounterClass::Outpatient);

        let base_a = appointment_for(&a, &BASE_PROFILE);
        assert!(
            base_a.get("meta").is_none(),
            "base R4 has no national meta.profile"
        );

        let uk_e = encounter_for(&e, &UK_CORE_PROFILE);
        assert_eq!(
            uk_e["meta"]["profile"][0],
            "https://fhir.hl7.org.uk/StructureDefinition/UKCore-Encounter"
        );

        let us_a = appointment_for(&a, &US_CORE_PROFILE);
        assert!(
            us_a.get("meta").is_none(),
            "US Core has no Appointment profile"
        );
        let us_e = encounter_for(&e, &US_CORE_PROFILE);
        assert_eq!(
            us_e["meta"]["profile"][0],
            "http://hl7.org/fhir/us/core/StructureDefinition/us-core-encounter"
        );

        assert_eq!(profile_by_id(" BASE "), Some(&BASE_PROFILE));
        assert_eq!(profile_by_id("wales"), Some(&WALES_PROFILE));
        assert_eq!(profile_by_id("uk-core"), Some(&UK_CORE_PROFILE));
        assert_eq!(profile_by_id("us-core"), Some(&US_CORE_PROFILE));
        assert_eq!(profile_by_id("atlantis"), None);

        let _lock = crate::config::TEST_ENV_LOCK.blocking_lock();
        let saved = std::env::var(PROFILE_ENV).ok();
        // SAFETY: test holds TEST_ENV_LOCK and restores PROFILE_ENV before returning.
        unsafe {
            std::env::remove_var(PROFILE_ENV);
        }
        assert_eq!(active_profile().unwrap(), &WALES_PROFILE);
        // SAFETY: test holds TEST_ENV_LOCK and restores PROFILE_ENV before returning.
        unsafe {
            std::env::set_var(PROFILE_ENV, "base");
        }
        assert_eq!(active_profile().unwrap(), &BASE_PROFILE);
        // SAFETY: test holds TEST_ENV_LOCK and restores PROFILE_ENV before returning.
        unsafe {
            std::env::set_var(PROFILE_ENV, "unknown-region");
        }
        assert!(active_profile().is_err());
        // SAFETY: restore original value.
        unsafe {
            match saved {
                Some(v) => std::env::set_var(PROFILE_ENV, v),
                None => std::env::remove_var(PROFILE_ENV),
            }
        }
    }
}
