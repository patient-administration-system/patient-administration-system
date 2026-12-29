//! FHIR R5 mappings for the PAS-owned reads (QUAL-39): `Appointment`, `Encounter`, `Slot` and `Schedule`.
//!
//! These replace the stored row with a `resourceType` added. R5 renamed or reshaped several elements the R4
//! mappings in [`super::r4`] use: `Appointment.reasonCode` is `reason` (a `CodeableReference`),
//! `Encounter.class` is a list, `Encounter.period` is `actualPeriod`, `Encounter.reasonCode` is
//! `reason.value`, `Schedule.serviceType` is a list of `CodeableReference`, and the encounter status
//! codes changed (`finished` is `completed`; `arrived` and `onleave` are a `subjectStatus` on a `planned`
//! or `on-hold` encounter). `scripts/validate-fhir.sh` checks each against the HL7 validator.
//!
//! Location (a bed), Coverage, Patient and Practitioner follow, and so do the `searchset` Bundles of Flag and
//! Observation. Patient and Practitioner are built from the upstream's open `data` map, so the mapping reads
//! what is there and assumes none of it: a name need not be given-and-family (a mononym or a `text` name is
//! kept), an identifier carries its own system, an address has no national shape, and a telecom or gender value
//! outside the R5 code set becomes `other` or `unknown` rather than being dropped or invented (NFR-26).
//!
//! **Not built:** `Slot.serviceType`, `Appointment.serviceType`, and `Appointment.basedOn`; the models do not
//! carry a coded service for those.

use axum::http::{HeaderMap, header};
use patient_administration_system_domain::jsonx::at as json_at;
use patient_administration_system_domain::jsonx::set as json_set;
use serde_json::{Map, Value, json};

use crate::models::appointment::{Appointment, AppointmentStatus};
use crate::models::coverage::{Coverage, CoverageKind, CoverageStatus};
use crate::models::encounter::{Encounter, EncounterClass, EncounterStatus};
use crate::models::facility::{Bed, BedStatus};
use crate::models::schedule::{Schedule, ScheduleOwner, Slot, SlotStatus};

const ACT_CODE: &str = "http://terminology.hl7.org/CodeSystem/v3-ActCode";
const SUBJECT_STATUS: &str = "http://terminology.hl7.org/CodeSystem/encounter-subject-status";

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

/// An appointment as an R5 `Appointment`.
pub fn appointment(a: &Appointment) -> Value {
    let patient = json!({ "reference": format!("Patient/{}", a.person_id) });
    let mut participants = vec![json!({ "actor": patient, "status": "accepted" })];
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
        "subject": patient,
        "start": a.start_datetime,
        "end": a.end_datetime,
        "created": a.created_at,
        "participant": participants,
    });
    if let Some(slot) = a.slot_id {
        json_set(
            &mut r,
            "slot",
            json!([{ "reference": format!("Slot/{slot}") }]),
        );
    }
    if let Some(reason) = a.reason.as_deref().filter(|t| !t.trim().is_empty()) {
        json_set(&mut r, "reason", json!([{ "concept": { "text": reason } }]));
    }
    if a.status == AppointmentStatus::Cancelled
        && let Some(why) = a
            .cancellation_reason
            .as_ref()
            .and_then(|c| serde_json::to_value(c).ok())
            .and_then(|v| v.as_str().map(str::to_string))
    {
        json_set(&mut r, "cancellationReason", json!({ "text": why }));
    }
    r
}

/// The R5 status, and the `subjectStatus` code when R5 keeps the PAS state there instead.
fn encounter_status(s: EncounterStatus) -> (&'static str, Option<&'static str>) {
    match s {
        EncounterStatus::Planned => ("planned", None),
        EncounterStatus::Arrived => ("planned", Some("arrived")),
        EncounterStatus::InProgress => ("in-progress", None),
        EncounterStatus::OnLeave => ("on-hold", Some("on-leave")),
        EncounterStatus::Finished => ("completed", None),
        EncounterStatus::Cancelled => ("cancelled", None),
    }
}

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

/// An encounter as an R5 `Encounter`.
pub fn encounter(e: &Encounter) -> Value {
    let (code, display) = encounter_class(e.class);
    let (status, subject_status) = encounter_status(e.status);
    let mut period = json!({ "start": e.period_start });
    if let Some(end) = e.period_end {
        json_set(&mut period, "end", json!(end));
    }
    let mut r = json!({
        "resourceType": "Encounter",
        "id": e.id,
        "status": status,
        "class": [{ "coding": [{ "system": ACT_CODE, "code": code, "display": display }] }],
        "subject": { "reference": format!("Patient/{}", e.person_id) },
        "actualPeriod": period,
    });
    if let Some(code) = subject_status {
        json_set(
            &mut r,
            "subjectStatus",
            json!({ "coding": [{ "system": SUBJECT_STATUS, "code": code }] }),
        );
    }
    if let Some(w) = e.worker_id {
        json_set(
            &mut r,
            "participant",
            json!([{ "actor": { "reference": format!("Practitioner/{w}") } }]),
        );
    }
    if let Some(reason) = e.reason.as_deref().filter(|t| !t.trim().is_empty()) {
        json_set(
            &mut r,
            "reason",
            json!([{ "value": [{ "concept": { "text": reason } }] }]),
        );
    }
    r
}

/// A slot as an R5 `Slot`.
pub fn slot(s: &Slot) -> Value {
    json!({
        "resourceType": "Slot",
        "id": s.id,
        "schedule": { "reference": format!("Schedule/{}", s.schedule_id) },
        "status": match s.status {
            SlotStatus::Free => "free",
            SlotStatus::Busy => "busy",
            SlotStatus::BlockedOut => "busy-unavailable",
        },
        "start": s.start_datetime,
        "end": s.end_datetime,
    })
}

/// A schedule as an R5 `Schedule`. Its owner is the one `actor`: a practitioner, a location (a bed or a
/// room) or a device (equipment).
pub fn schedule(s: &Schedule) -> Value {
    let actor = match &s.owner {
        ScheduleOwner::Practitioner(id) => format!("Practitioner/{id}"),
        ScheduleOwner::Bed(id) | ScheduleOwner::Room(id) => format!("Location/{id}"),
        ScheduleOwner::Equipment(id) => format!("Device/{id}"),
    };
    let mut r = json!({
        "resourceType": "Schedule",
        "id": s.id,
        "active": s.active,
        "actor": [{ "reference": actor }],
    });
    if !s.service_type.trim().is_empty() {
        json_set(
            &mut r,
            "serviceType",
            json!([{ "concept": { "text": s.service_type } }]),
        );
    }
    r
}

/// The address this R5 endpoint answers at: `PAS_FHIR_R5_BASE_URL` (no trailing slash) when set, otherwise built
/// from the request's `Host` (and `X-Forwarded-Proto`). A `searchset` entry's `fullUrl` and the relative
/// references inside it are resolved against it.
pub fn base_url(headers: &HeaderMap) -> String {
    request_base(R5_BASE_URL_VAR, headers, "/fhir")
}

/// The setting that fixes the R5 endpoint's address.
pub const R5_BASE_URL_VAR: &str = "PAS_FHIR_R5_BASE_URL";
/// The setting that fixes the R4 endpoint's address.
pub const R4_BASE_URL_VAR: &str = "PAS_FHIR_BASE_URL";

/// The address of a FHIR endpoint: the setting `var` (no trailing slash) when set, otherwise the request's
/// `Host` (and `X-Forwarded-Proto`) with `path`.
///
/// A caller writes its own `Host`, and the answer's links and a bulk export's file addresses are built on it,
/// so a `Host` that is anything but a name or address with an optional port is not used (NFR-45): the link
/// then names `localhost`, which leads nowhere, and never a place the caller chose to smuggle in.
pub fn request_base(var: &str, headers: &HeaderMap, path: &str) -> String {
    if let Some(b) = crate::config::env::text(var) {
        return b.trim_end_matches('/').to_string();
    }
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .filter(|h| plain_host(h))
        .unwrap_or("localhost");
    let scheme = match headers
        .get("x-forwarded-proto")
        .and_then(|h| h.to_str().ok())
    {
        Some("https") => "https",
        _ => "http",
    };
    format!("{scheme}://{host}{path}")
}

/// Whether `host` is only a host name or an address, with an optional port: no user name, path, query,
/// space or anything else that would change where a link built on it leads.
fn plain_host(host: &str) -> bool {
    let (name, port) = match host.strip_prefix('[') {
        // An IPv6 literal: `[::1]` or `[::1]:8080`.
        Some(rest) => match rest.split_once(']') {
            Some((address, after)) => {
                if address.parse::<std::net::Ipv6Addr>().is_err() {
                    return false;
                }
                match after.strip_prefix(':') {
                    Some(port) => (None, Some(port)),
                    None if after.is_empty() => (None, None),
                    None => return false,
                }
            }
            None => return false,
        },
        None => match host.rsplit_once(':') {
            Some((name, port)) => (Some(name), Some(port)),
            None => (Some(host), None),
        },
    };
    let name_ok = name.is_none_or(|n| {
        !n.is_empty()
            && n.len() <= 253
            && n.split('.').all(|label| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
    });
    let port_ok = port.is_none_or(|p| {
        !p.is_empty()
            && p.len() <= 5
            && p.bytes().all(|b| b.is_ascii_digit())
            && p.parse::<u16>().is_ok()
    });
    name_ok && port_ok
}

/// A `searchset` Bundle: each entry has the `fullUrl` and `search.mode` R5 asks for, and the Bundle a `self`
/// link naming the search (`self_url` is the path and query that was asked).
pub fn searchset(base: &str, self_url: &str, resources: Vec<Value>) -> Value {
    json!({
        "resourceType": "Bundle",
        "type": "searchset",
        "total": resources.len(),
        "link": [{ "relation": "self", "url": format!("{base}{self_url}") }],
        "entry": resources.into_iter().map(|r| json!({
            "fullUrl": format!("{base}/{}/{}", json_at(&r, "resourceType").as_str().unwrap_or(""), json_at(&r, "id").as_str().unwrap_or("")),
            "resource": r,
            "search": { "mode": "match" },
        })).collect::<Vec<_>>(),
    })
}

/// A bed as an R5 `Location` (`form` bed, `operationalStatus` from the HL7 v2 bed status table).
pub fn location(b: &Bed) -> Value {
    let (status, op) = match b.status {
        BedStatus::Available => ("active", "U"),
        BedStatus::Occupied => ("active", "O"),
        BedStatus::Reserved => ("active", "U"),
        BedStatus::OutOfService => ("inactive", "C"),
        BedStatus::Cleaning => ("active", "H"),
    };
    json!({
        "resourceType": "Location",
        "id": b.id,
        "identifier": [{ "value": b.code }],
        "status": status,
        "operationalStatus": { "system": "http://terminology.hl7.org/CodeSystem/v2-0116", "code": op },
        "name": b.name,
        "mode": "instance",
        "form": { "coding": [{
            "system": "http://terminology.hl7.org/CodeSystem/location-physical-type",
            "code": "bd",
            "display": "Bed",
        }] },
    })
}

const RELATIONSHIPS: [&str; 7] = [
    "child", "parent", "spouse", "common", "other", "self", "injured",
];

/// A coverage as an R5 `Coverage`. The payer is the `insurer` by name and identifier; the policy number is the
/// member-number `identifier`; a group number is a `class` of type `group`.
pub fn coverage(c: &Coverage) -> Value {
    let mut insurer = json!({ "display": c.payor_name });
    if let Some(id) = c
        .payor_identifier
        .as_deref()
        .filter(|t| !t.trim().is_empty())
    {
        json_set(&mut insurer, "identifier", json!({ "value": id }));
    }
    let mut period = json!({ "start": c.start_date });
    if let Some(end) = c.end_date {
        json_set(&mut period, "end", json!(end));
    }
    let mut r = json!({
        "resourceType": "Coverage",
        "id": c.id,
        "meta": { "lastUpdated": c.updated_at },
        "status": match c.status {
            CoverageStatus::Active => "active",
            CoverageStatus::Cancelled => "cancelled",
            CoverageStatus::Draft => "draft",
            CoverageStatus::EnteredInError => "entered-in-error",
        },
        "kind": match c.kind {
            CoverageKind::Insurance => "insurance",
            CoverageKind::SelfPay => "self-pay",
            CoverageKind::Other => "other",
        },
        "beneficiary": { "reference": format!("Patient/{}", c.person_id) },
        "insurer": insurer,
        "period": period,
    });
    if !c.policy_number.trim().is_empty() {
        json_set(
            &mut r,
            "identifier",
            json!([{
                "type": { "coding": [{ "system": "http://terminology.hl7.org/CodeSystem/v2-0203", "code": "MB" }] },
                "value": c.policy_number,
            }]),
        );
    }
    if let Some(sub) = c.subscriber_id {
        json_set(
            &mut r,
            "subscriber",
            json!({ "reference": format!("Patient/{sub}") }),
        );
    }
    if let Some(g) = c.group_number.as_deref().filter(|t| !t.trim().is_empty()) {
        json_set(
            &mut r,
            "class",
            json!([{
                "type": { "coding": [{ "system": "http://terminology.hl7.org/CodeSystem/coverage-class", "code": "group" }] },
                "value": { "value": g },
            }]),
        );
    }
    let rel = c.relationship.trim().to_lowercase();
    if !rel.is_empty() {
        let relationship = if RELATIONSHIPS.contains(&rel.as_str()) {
            json!({ "coding": [{ "system": "http://terminology.hl7.org/CodeSystem/subscriber-relationship", "code": rel }] })
        } else {
            json!({ "text": c.relationship })
        };
        json_set(&mut r, "relationship", relationship);
    }
    r
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

fn coded(v: &Value, key: &str, allowed: &[&str], other: &str) -> Option<Value> {
    text(v, key).map(|t| {
        let t = t.to_lowercase();
        json!(if allowed.contains(&t.as_str()) {
            t.as_str()
        } else {
            other
        })
    })
}

/// A name from the upstream: an object (`family`, `given` as a list or one string, `text`, `prefix`, `suffix`)
/// or a bare string, which is kept as `text`. Nothing is split or reordered.
fn human_name(v: &Value) -> Option<Value> {
    let mut out = Map::new();
    match v {
        Value::String(t) if !t.trim().is_empty() => {
            out.insert("text".into(), json!(t.trim()));
        }
        Value::Object(_) => {
            for (src, dst) in [("family", "family"), ("text", "text")] {
                if let Some(t) = text(v, src) {
                    out.insert(dst.into(), json!(t));
                }
            }
            for key in ["given", "prefix", "suffix"] {
                let list: Vec<&str> = match v.get(key) {
                    Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
                    Some(Value::String(t)) => vec![t.as_str()],
                    _ => vec![],
                };
                let list: Vec<&str> = list
                    .into_iter()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .collect();
                if !list.is_empty() {
                    out.insert(key.into(), json!(list));
                }
            }
        }
        _ => {}
    }
    if out.is_empty() {
        return None;
    }
    let marked = text(v, "use").or_else(|| text(v, "use_type"));
    if let Some(kind) = marked
        .map(str::to_lowercase)
        .filter(|u| NAME_USES.contains(&u.as_str()))
    {
        out.insert("use".into(), json!(kind));
    }
    Some(Value::Object(out))
}

/// FHIR's `NameUse`, a required binding: another word is left out.
const NAME_USES: [&str; 7] = [
    "usual",
    "official",
    "temp",
    "nickname",
    "anonymous",
    "old",
    "maiden",
];

fn list<'a>(v: &'a Value, key: &str) -> Vec<&'a Value> {
    match v.get(key) {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(o @ Value::Object(_)) => vec![o],
        _ => vec![],
    }
}

/// A person or worker from the upstream as an R5 `Patient` or `Practitioner`. Reads `name`, `gender`,
/// `birth_date`, `identifiers`, `telecom`, `addresses` and `active`; whatever else the upstream sends is not
/// carried. A `birth_date` that is not a FHIR date (`YYYY`, `YYYY-MM` or `YYYY-MM-DD`) is left out.
pub fn person(resource_type: &str, id: uuid::Uuid, data: &Map<String, Value>) -> Value {
    let v = Value::Object(data.clone());
    let mut r = json!({ "resourceType": resource_type, "id": id });
    if let Some(a) = v.get("active").and_then(Value::as_bool) {
        json_set(&mut r, "active", json!(a));
    }
    // The name they go by is given with the one they are recorded under (FR-283). Other names, such as a former one,
    // are not passed on.
    let usual =
        crate::communication::names::usual(data, crate::communication::contact_points::today());
    let own = list(&v, "name");
    let names: Vec<Value> = own
        .iter()
        .copied()
        .chain(usual.filter(|u| !own.contains(u)))
        .filter_map(human_name)
        .collect();
    if !names.is_empty() {
        json_set(&mut r, "name", json!(names));
    }
    if let Some(g) = coded(
        &v,
        "gender",
        &["male", "female", "other", "unknown"],
        "other",
    ) {
        json_set(&mut r, "gender", g);
    }
    if let Some(d) = text(&v, "birth_date").filter(|d| {
        let parts: Vec<&str> = d.split('-').collect();
        (1..=3).contains(&parts.len())
            && parts.iter().enumerate().all(|(i, p)| {
                p.len() == if i == 0 { 4 } else { 2 } && p.bytes().all(|b| b.is_ascii_digit())
            })
    }) {
        json_set(&mut r, "birthDate", json!(d));
    }
    let identifiers: Vec<Value> = list(&v, "identifiers")
        .into_iter()
        .filter_map(|i| {
            let value = text(i, "value")?;
            let mut o = json!({ "value": value });
            let key = text(i, "use").map_or("use_type", |_| "use");
            if let Some(u) = coded(
                i,
                key,
                &["usual", "official", "temp", "secondary", "old"],
                "",
            )
            .filter(|u| u != "")
            {
                json_set(&mut o, "use", u);
            }
            // An identifier's system is a URI; anything else the upstream calls it is its type, as text.
            if let Some(sys) = text(i, "system").filter(|s| s.contains(':')) {
                json_set(&mut o, "system", json!(sys));
            } else if let Some(t) = text(i, "system").or_else(|| text(i, "type")) {
                json_set(&mut o, "type", json!({ "text": t }));
            }
            // Who assigned it, only when the upstream says (PCC-5); never filled in.
            if let Some(a) = text(i, "assigner") {
                json_set(&mut o, "assigner", json!({ "display": a }));
            }
            Some(o)
        })
        .collect();
    if !identifiers.is_empty() {
        json_set(&mut r, "identifier", json!(identifiers));
    }
    let telecom: Vec<Value> = list(&v, "telecom")
        .into_iter()
        .filter_map(|t| {
            let value = text(t, "value")?;
            let mut o = json!({ "value": value });
            if let Some(s) = coded(
                t,
                "system",
                &["phone", "fax", "email", "pager", "url", "sms", "other"],
                "other",
            ) {
                json_set(&mut o, "system", s);
            }
            // Our word for it, or person-service's (FND-144).
            let key = text(t, "use").map_or("use_type", |_| "use");
            if let Some(u) =
                coded(t, key, &["home", "work", "temp", "old", "mobile"], "").filter(|u| u != "")
            {
                json_set(&mut o, "use", u);
            }
            Some(o)
        })
        .collect();
    if !telecom.is_empty() {
        json_set(&mut r, "telecom", json!(telecom));
    }
    let addresses: Vec<Value> = list(&v, "addresses")
        .into_iter()
        .filter_map(|a| {
            let mut o = Map::new();
            let lines = crate::communication::postal::Postal::read(a).lines;
            if !lines.is_empty() {
                o.insert("line".into(), json!(lines));
            }
            for (src, dst) in [
                ("city", "city"),
                ("state", "state"),
                ("postal_code", "postalCode"),
                ("country", "country"),
            ] {
                if let Some(t) = text(a, src) {
                    o.insert(dst.into(), json!(t));
                }
            }
            let key = text(a, "use").map_or("use_type", |_| "use");
            if let Some(u) =
                coded(a, key, &["home", "work", "temp", "old", "billing"], "").filter(|u| u != "")
            {
                o.insert("use".into(), u);
            }
            (!o.is_empty()).then_some(Value::Object(o))
        })
        .collect();
    if !addresses.is_empty() {
        json_set(&mut r, "address", json!(addresses));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use uuid::Uuid;

    #[test]
    fn slot_names_its_schedule_and_blocked_out_is_busy_unavailable() {
        let mut s = Slot::new(Uuid::new_v4(), Timestamp::now(), Timestamp::now());
        s.status = SlotStatus::BlockedOut;
        let v = slot(&s);
        assert_eq!(v["status"], "busy-unavailable");
        assert_eq!(
            v["schedule"]["reference"],
            format!("Schedule/{}", s.schedule_id)
        );
        assert!(v.get("start_datetime").is_none());
    }

    #[test]
    fn schedule_has_an_actor_per_owner_kind() {
        let id = Uuid::new_v4();
        let v = schedule(&Schedule::new(ScheduleOwner::Bed(id), "general".into()));
        assert_eq!(v["actor"][0]["reference"], format!("Location/{id}"));
        assert_eq!(v["serviceType"][0]["concept"]["text"], "general");
        let v = schedule(&Schedule::new(ScheduleOwner::Equipment(id), String::new()));
        assert_eq!(v["actor"][0]["reference"], format!("Device/{id}"));
        assert!(v.get("serviceType").is_none());
    }

    #[test]
    fn arrived_encounter_is_planned_with_a_subject_status() {
        assert_eq!(
            encounter_status(EncounterStatus::Arrived),
            ("planned", Some("arrived"))
        );
        assert_eq!(
            encounter_status(EncounterStatus::Finished),
            ("completed", None)
        );
    }
    #[test]
    fn a_person_keeps_a_mononym_and_a_non_uri_identifier_system_and_drops_a_bad_date() {
        let data = json!({
            "name": { "text": "Sukarno" },
            "gender": "nonbinary",
            "birth_date": "15/01/1990",
            "identifiers": [{ "system": "national-id", "value": "A-1" }, { "system": "urn:oid:1.2.3", "value": "B-2" }],
            "telecom": [{ "system": "whatsapp", "value": "+62 21 555 0100" }],
            "addresses": [{ "line1": "Jl. Merdeka 1", "city": "Jakarta", "postal_code": "10110", "country": "ID" }],
        });
        let v = person("Patient", Uuid::nil(), data.as_object().unwrap());
        assert_eq!(v["name"][0]["text"], "Sukarno");
        assert!(v["name"][0].get("family").is_none());
        assert_eq!(v["gender"], "other");
        assert!(v.get("birthDate").is_none());
        assert_eq!(v["identifier"][0]["type"]["text"], "national-id");
        assert_eq!(v["identifier"][1]["system"], "urn:oid:1.2.3");
        assert_eq!(v["telecom"][0]["system"], "other");
        assert_eq!(v["address"][0]["postalCode"], "10110");
        assert!(
            v["identifier"][0].get("assigner").is_none(),
            "an assigner is never invented"
        );
    }

    #[test]
    fn an_identifier_names_its_assigner_only_when_the_upstream_does() {
        let data = json!({ "identifiers": [{ "system": "MR", "value": "M-1", "assigner": "General Hospital" }] });
        let v = person("Patient", Uuid::nil(), data.as_object().unwrap());
        assert_eq!(
            v["identifier"][0]["assigner"]["display"],
            "General Hospital"
        );
    }

    #[test]
    fn searchset_has_full_urls_a_self_link_and_match_modes() {
        let id = Uuid::new_v4().to_string();
        let b = searchset(
            "https://h/fhir",
            "/Flag?patient=x",
            vec![json!({ "resourceType": "Flag", "id": id })],
        );
        assert_eq!(b["link"][0]["url"], "https://h/fhir/Flag?patient=x");
        assert_eq!(
            b["entry"][0]["fullUrl"],
            format!("https://h/fhir/Flag/{id}")
        );
        assert_eq!(b["entry"][0]["search"]["mode"], "match");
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
            (AppointmentStatus::NoShow, "noshow"),
        ] {
            let mut a = Appointment::new(Uuid::new_v4(), Timestamp::now(), Timestamp::now());
            a.status = s;
            assert_eq!(appointment(&a)["status"], want);
        }
        let mut a = Appointment::new(Uuid::new_v4(), Timestamp::now(), Timestamp::now());
        a.status = AppointmentStatus::Cancelled;
        a.cancellation_reason = Some(CancellationReason::PatientRequest);
        a.worker_id = Some(Uuid::new_v4());
        a.slot_id = Some(Uuid::new_v4());
        a.reason = Some("knee".into());
        let v = appointment(&a);
        assert!(v["cancellationReason"]["text"].is_string());
        assert_eq!(v["participant"].as_array().unwrap().len(), 2);
        assert_eq!(v["reason"][0]["concept"]["text"], "knee");
        assert!(
            v["slot"][0]["reference"]
                .as_str()
                .unwrap()
                .starts_with("Slot/")
        );
        a.reason = Some("  ".into());
        assert!(appointment(&a).get("reason").is_none());
    }

    #[test]
    fn every_encounter_status_and_class_maps_and_optional_parts_appear() {
        for (s, want, sub) in [
            (EncounterStatus::Planned, "planned", None),
            (EncounterStatus::InProgress, "in-progress", None),
            (EncounterStatus::OnLeave, "on-hold", Some("on-leave")),
            (EncounterStatus::Cancelled, "cancelled", None),
        ] {
            assert_eq!(encounter_status(s), (want, sub));
        }
        for (c, code) in [
            (EncounterClass::Outpatient, "AMB"),
            (EncounterClass::Inpatient, "IMP"),
            (EncounterClass::Emergency, "EMER"),
            (EncounterClass::DayCase, "SS"),
            (EncounterClass::HomeCare, "HH"),
            (EncounterClass::Virtual, "VR"),
        ] {
            assert_eq!(encounter_class(c).0, code);
        }
        let mut e = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
        e.status = EncounterStatus::OnLeave;
        e.period_end = Some(Timestamp::now());
        e.worker_id = Some(Uuid::new_v4());
        e.reason = Some("chest pain".into());
        let v = encounter(&e);
        assert_eq!(v["subjectStatus"]["coding"][0]["code"], "on-leave");
        assert!(v["actualPeriod"]["end"].is_string());
        assert!(
            v["participant"][0]["actor"]["reference"]
                .as_str()
                .unwrap()
                .starts_with("Practitioner/")
        );
        assert_eq!(v["reason"][0]["value"][0]["concept"]["text"], "chest pain");
    }

    #[test]
    fn slots_schedules_and_beds_cover_every_state() {
        for (s, want) in [(SlotStatus::Free, "free"), (SlotStatus::Busy, "busy")] {
            let mut slot_row = Slot::new(Uuid::new_v4(), Timestamp::now(), Timestamp::now());
            slot_row.status = s;
            assert_eq!(slot(&slot_row)["status"], want);
        }
        let id = Uuid::new_v4();
        for (owner, prefix) in [
            (ScheduleOwner::Practitioner(id), "Practitioner/"),
            (ScheduleOwner::Room(id), "Location/"),
        ] {
            let v = schedule(&Schedule::new(owner, "x".into()));
            assert!(
                v["actor"][0]["reference"]
                    .as_str()
                    .unwrap()
                    .starts_with(prefix)
            );
        }
        for (st, status, op) in [
            (BedStatus::Available, "active", "U"),
            (BedStatus::Occupied, "active", "O"),
            (BedStatus::Reserved, "active", "U"),
            (BedStatus::OutOfService, "inactive", "C"),
            (BedStatus::Cleaning, "active", "H"),
        ] {
            let mut bed = Bed::new(Uuid::new_v4(), "Bed 1".into(), "B1".into());
            bed.status = st;
            let v = location(&bed);
            assert_eq!(
                (
                    v["status"].as_str(),
                    v["operationalStatus"]["code"].as_str()
                ),
                (Some(status), Some(op))
            );
            assert_eq!(v["identifier"][0]["value"], "B1");
        }
    }

    #[test]
    fn a_coverage_maps_its_state_kind_and_optional_parts() {
        let mut c = Coverage::new(Uuid::new_v4(), "Payer", "POL-1");
        let bare = coverage(&c);
        assert_eq!(bare["status"], "active");
        assert_eq!(bare["kind"], "insurance");
        assert!(bare.get("class").is_none() && bare.get("subscriber").is_none());
        assert_eq!(bare["identifier"][0]["value"], "POL-1");
        for (s, want) in [
            (CoverageStatus::Cancelled, "cancelled"),
            (CoverageStatus::Draft, "draft"),
            (CoverageStatus::EnteredInError, "entered-in-error"),
        ] {
            c.status = s;
            assert_eq!(coverage(&c)["status"], want);
        }
        for (k, want) in [
            (CoverageKind::SelfPay, "self-pay"),
            (CoverageKind::Other, "other"),
        ] {
            c.kind = k;
            assert_eq!(coverage(&c)["kind"], want);
        }
        c.payor_identifier = Some("EIN-9".into());
        c.subscriber_id = Some(Uuid::new_v4());
        c.group_number = Some("G7".into());
        c.end_date = Some(c.start_date);
        c.policy_number = "  ".into();
        c.relationship = "Spouse".into();
        let v = coverage(&c);
        assert_eq!(v["insurer"]["identifier"]["value"], "EIN-9");
        assert!(
            v["subscriber"]["reference"]
                .as_str()
                .unwrap()
                .starts_with("Patient/")
        );
        assert_eq!(v["class"][0]["value"]["value"], "G7");
        assert!(v["period"]["end"].is_string());
        assert!(
            v.get("identifier").is_none(),
            "a blank policy number is no identifier"
        );
        assert_eq!(v["relationship"]["coding"][0]["code"], "spouse");
        c.relationship = "godparent".into();
        assert_eq!(coverage(&c)["relationship"]["text"], "godparent");
        c.relationship = " ".into();
        assert!(coverage(&c).get("relationship").is_none());
    }

    /// NFR-45: a `Host` that is more than a name or address and a port never reaches a link.
    #[test]
    fn a_hostile_host_header_never_reaches_a_link() {
        // A setting no deployment has, so the request's headers decide.
        let base = |host: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::HOST, host.parse().unwrap());
            request_base("PAS_TEST_NO_SUCH_BASE_URL", &h, "/fhir")
        };
        for good in [
            "pas.example",
            "pas.example:8443",
            "localhost:8080",
            "10.0.0.5",
            "[::1]",
            "[2001:db8::1]:8080",
            "pas_api.internal",
        ] {
            assert_eq!(base(good), format!("http://{good}/fhir"), "{good}");
        }
        for bad in [
            "evil.example/x?",
            "user:secret@evil.example",
            "evil.example#",
            "pas.example:80:80",
            "pas.example:port",
            "pas.example:99999",
            "pas..example",
            ".",
            ":8080",
            "[::1",
            "[not-an-address]",
            "[::1]x",
            "a b",
            "evil.example\\@pas.example",
            "evil.example%2f",
            "<script>",
        ] {
            assert_eq!(base(bad), "http://localhost/fhir", "{bad}");
        }
        // A missing or unreadable Host is the same.
        assert_eq!(
            request_base("PAS_TEST_NO_SUCH_BASE_URL", &HeaderMap::new(), "/fhir/r4"),
            "http://localhost/fhir/r4"
        );
        // The scheme is `https` only when the proxy says exactly that.
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "pas.example".parse().unwrap());
        h.insert("x-forwarded-proto", "javascript".parse().unwrap());
        assert_eq!(
            request_base("PAS_TEST_NO_SUCH_BASE_URL", &h, "/fhir"),
            "http://pas.example/fhir"
        );
    }

    /// FR-283: the name a person goes by is given with the one they are recorded under, each marked; a former one is not.
    #[test]
    fn the_name_a_person_goes_by_is_in_the_patient_resource() {
        let read = |data: Value| person("Patient", Uuid::new_v4(), data.as_object().unwrap());
        let official = json!({ "use": "official", "family": "Doe", "given": ["Jane", "Marie"] });
        let usual = json!({ "use": "usual", "family": "Doe", "given": ["Marie"] });
        let v = read(json!({
            "name": { "use_type": "Official", "family": "Doe", "given": ["Jane", "Marie"] },
            "additional_names": [
                { "use_type": "maiden", "family": "Roe", "given": ["Jane"] },
                { "use_type": "usual", "family": "Doe", "given": ["Marie"] }
            ]
        }));
        assert_eq!(v["name"], json!([official, usual]));
        // Once only when the record lists them together, and a use FHIR does not know is left out.
        let v = read(json!({ "name": [usual, official] }));
        assert_eq!(v["name"], json!([usual, official]));
        let v = read(json!({ "name": { "use": "stage", "family": "Doe" } }));
        assert_eq!(v["name"], json!([{ "family": "Doe" }]));
    }

    #[test]
    fn the_base_url_and_a_searchset_name_where_they_were_asked() {
        let mut h = HeaderMap::new();
        if std::env::var("PAS_FHIR_R5_BASE_URL").is_err() {
            assert_eq!(base_url(&h), "http://localhost/fhir");
        }
        h.insert(header::HOST, "pas.example".parse().unwrap());
        h.insert("x-forwarded-proto", "https".parse().unwrap());
        let base = base_url(&h);
        if std::env::var("PAS_FHIR_R5_BASE_URL").is_err() {
            assert_eq!(base, "https://pas.example/fhir");
        }
        let b = searchset(
            "http://h/fhir",
            "/Slot?x=1",
            vec![json!({"resourceType": "Slot", "id": "s1"})],
        );
        assert_eq!(b["total"], 1);
        assert_eq!(b["entry"][0]["fullUrl"], "http://h/fhir/Slot/s1");
        assert_eq!(b["link"][0]["url"], "http://h/fhir/Slot?x=1");
    }

    #[test]
    fn a_person_carries_names_telecom_addresses_and_identifiers() {
        let data = json!({
            "active": true,
            "name": [{ "family": "Lovelace", "given": ["Ada", " "], "prefix": "Dr", "suffix": ["PhD"], "text": "Ada L" }, "Bare Name", 7, { "family": " " }],
            "gender": "FEMALE",
            "birth_date": "1990-01",
            "identifiers": [
                { "system": "urn:oid:1.2", "value": "A1", "assigner": "Registry" },
                { "type": "mrn", "value": "B2" },
                { "value": " " }
            ],
            "telecom": [
                { "system": "EMAIL", "value": "a@b.c", "use": "work" },
                { "system": "carrier-pigeon", "value": "coo", "use": "never" },
                { "system": "phone", "value": "07700900001", "use_type": "mobile" },
                { "system": "phone" }
            ],
            "addresses": [
                { "line1": "1 High St", "line2": "Flat 2", "city": "Leeds", "state": "WY", "postal_code": "LS1", "country": "GB", "use_type": "home" },
                { "line1": "9 Old Rd", "use": "old" },
                { "use_type": "mystery" },
                {}
            ],
        });
        let v = person("Practitioner", Uuid::new_v4(), data.as_object().unwrap());
        assert_eq!(v["resourceType"], "Practitioner");
        assert_eq!(v["active"], true);
        assert_eq!(v["name"].as_array().unwrap().len(), 2);
        assert_eq!(v["name"][0]["given"], json!(["Ada"]));
        assert_eq!(v["name"][0]["prefix"], json!(["Dr"]));
        assert_eq!(v["gender"], "female");
        assert_eq!(v["birthDate"], "1990-01");
        assert_eq!(v["identifier"].as_array().unwrap().len(), 2);
        assert_eq!(v["identifier"][0]["assigner"]["display"], "Registry");
        assert_eq!(v["identifier"][1]["type"]["text"], "mrn");
        assert_eq!(v["telecom"][0]["system"], "email");
        assert_eq!(v["telecom"][0]["use"], "work");
        assert_eq!(v["telecom"][1]["system"], "other");
        assert!(v["telecom"][1].get("use").is_none());
        assert_eq!(
            v["telecom"][2]["use"], "mobile",
            "person-service says use_type"
        );
        assert_eq!(v["address"].as_array().unwrap().len(), 2);
        assert_eq!(v["address"][0]["line"], json!(["1 High St", "Flat 2"]));
        assert_eq!(v["address"][0]["postalCode"], "LS1");
        assert_eq!(v["address"][0]["use"], "home");
        assert_eq!(v["address"][1]["use"], "old");
        // Nothing in: nothing out but the type and id.
        let empty = person("Patient", Uuid::new_v4(), &Map::new());
        assert_eq!(empty.as_object().unwrap().len(), 2);
    }

    #[test]
    fn base_url_honors_env_override_and_trims_trailing_slash() {
        let prev = std::env::var("PAS_FHIR_R5_BASE_URL").ok();
        // SAFETY: unit test restores env var before returning.
        unsafe { std::env::set_var("PAS_FHIR_R5_BASE_URL", "https://fhir.example.wales/r5/") };
        assert_eq!(base_url(&HeaderMap::new()), "https://fhir.example.wales/r5");
        // SAFETY: restore.
        unsafe {
            match prev {
                Some(v) => std::env::set_var("PAS_FHIR_R5_BASE_URL", v),
                None => std::env::remove_var("PAS_FHIR_R5_BASE_URL"),
            }
        }
    }
}
