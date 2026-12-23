//! `audit_log` rows as FHIR R4 `AuditEvent`s in the shape of IHE Basic Audit Log Patterns (BALP) (NEW-9).
//!
//! BALP targets FHIR R4 (4.0.1), and the PAS FHIR endpoint speaks R5, so the export has its own route
//! (`GET /api/audit/balp`) and is **not** in the R5 capability statement. An event names a BALP profile in
//! `meta.profile` only when [`violations`] finds nothing wrong with it against the constraints below; a row
//! that cannot meet them (no client address, no user, an action that is not a create, read, update or
//! delete) is still exported, without the claim.
//!
//! The constraints checked are those of the BALP `Read`, `Create`, `Update` and `Delete` profiles and their
//! `Patient` variants as published at <https://profiles.ihe.net/ITI/BALP/> (read 2026-10-23): `type` is
//! `rest`; one `subtype` from the RESTful interaction codes; `action` `R`, `C`, `U` or `D`; `outcome` `0`;
//! a `recorded` instant; a client agent and a server agent (their codes depend on the action: see `roles`), each with `who`,
//! `requestor` and `network`; an optional user agent (`IRCP`, `requestor` true); `source.observer`; a data
//! entity (type 2) with `what` and `role`; and, for the Patient variants, a patient entity (type 1, role 1).
//! This is a structural check written from those pages. It is **not** the validator: the official HL7
//! validator (6.10.4, with `ihe.iti.balp#1.1.4`) found that the first version had the client and server
//! codes the wrong way round, and `scripts/validate-fhir.sh` now runs it over real exports.

use crate::jsonx::at as json_at;
use crate::jsonx::set as json_set;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

/// One row of the audit log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = audit::Entry)]
pub struct Entry {
    pub id: Uuid,
    pub entity_type: String,
    pub entity_id: Uuid,
    pub action: String,
    #[schema(required = true)]
    pub old_value: Option<serde_json::Value>,
    #[schema(required = true)]
    pub new_value: Option<serde_json::Value>,
    #[schema(required = true)]
    pub user_id: Option<String>,
    #[schema(required = true)]
    pub user_ip: Option<String>,
    #[schema(required = true)]
    pub user_agent: Option<String>,
    #[schema(required = true)]
    pub reason_code: Option<String>,
    #[schema(required = true)]
    pub context: Option<serde_json::Value>,
    #[schema(value_type = String, format = DateTime)]
    pub at: jiff::Timestamp,
}

const PROFILE_BASE: &str = "https://profiles.ihe.net/ITI/BALP/StructureDefinition/";
const DCM: &str = "http://dicom.nema.org/resources/ontology/DCM";
const ENTITY_TYPE: &str = "http://terminology.hl7.org/CodeSystem/audit-entity-type";
const ENTITY_ROLE: &str = "http://terminology.hl7.org/CodeSystem/object-role";
const INTERACTION: &str = "http://hl7.org/fhir/restful-interaction";
const AUDIT_TYPE: &str = "http://terminology.hl7.org/CodeSystem/audit-event-type";
const PARTICIPATION: &str = "http://terminology.hl7.org/CodeSystem/v3-ParticipationType";
const PROVENANCE_PARTICIPANT: &str =
    "http://terminology.hl7.org/CodeSystem/provenance-participant-type";

/// The `(system, code)` that types the client and the server agent in each BALP profile, by action. They
/// differ: Read has the client as DICOM 110152 and the server as 110153, Create and Update the other way
/// round, and Delete has the client as 110150 and the server as `custodian`. These are the profile
/// StructureDefinitions of `ihe.iti.balp#1.1.4` (`agent:client.type`, `agent:server.type`), which the
/// validator checks; the IHE pages read differently, so the package wins.
fn roles(action: &str) -> [(&'static str, &'static str); 2] {
    match action {
        "C" | "U" => [(DCM, "110153"), (DCM, "110152")],
        "D" => [(DCM, "110150"), (PROVENANCE_PARTICIPANT, "custodian")],
        _ => [(DCM, "110152"), (DCM, "110153")],
    }
}

/// The name the PAS gives itself as the system that observed the event.
pub const SYSTEM_NAME: &str = "patient-administration-system";

/// What a row says happened, in BALP terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Read,
    Create,
    Update,
    Delete,
    /// Anything else (a domain verb with no old and new value): action `E`, no BALP profile.
    Execute,
}

impl Kind {
    fn of(row: &Entry) -> Self {
        if row.action == "read" {
            return Self::Read;
        }
        match (&row.old_value, &row.new_value) {
            (None, Some(_)) => Self::Create,
            (Some(_), None) => Self::Delete,
            (Some(_), Some(_)) => Self::Update,
            (None, None) => Self::Execute,
        }
    }

    fn action(self) -> &'static str {
        match self {
            Self::Read => "R",
            Self::Create => "C",
            Self::Update => "U",
            Self::Delete => "D",
            Self::Execute => "E",
        }
    }

    fn interaction(self) -> Option<&'static str> {
        match self {
            Self::Read => Some("read"),
            Self::Create => Some("create"),
            Self::Update => Some("update"),
            Self::Delete => Some("delete"),
            Self::Execute => None,
        }
    }

    fn profile_name(self) -> Option<&'static str> {
        match self {
            Self::Read => Some("Read"),
            Self::Create => Some("Create"),
            Self::Update => Some("Update"),
            Self::Delete => Some("Delete"),
            Self::Execute => None,
        }
    }
}

/// The FHIR resource type behind an `entity_type`, where there is one.
fn resource_type(entity_type: &str) -> Option<&'static str> {
    match entity_type {
        "patient" => Some("Patient"),
        "appointment" => Some("Appointment"),
        "encounter" => Some("Encounter"),
        "slot" => Some("Slot"),
        _ => None,
    }
}

fn coding(system: &str, code: &str) -> Value {
    json!({ "system": system, "code": code })
}

/// A row as an `AuditEvent`. `server_address` is this server's machine name, when known.
pub fn to_audit_event(row: &Entry, server_address: Option<&str>) -> Value {
    let kind = Kind::of(row);
    let is_patient = row.entity_type == "patient";
    let what = match resource_type(&row.entity_type) {
        Some(t) => json!({ "reference": format!("{t}/{}", row.entity_id) }),
        None => json!({ "reference": format!("urn:uuid:{}", row.entity_id) }),
    };

    let [(client_system, client_code), (server_system, server_code)] = roles(kind.action());
    let mut client = json!({
        "type": { "coding": [coding(client_system, client_code)] },
        "requestor": false,
    });
    let ip = row.user_ip.as_deref().filter(|a| !a.trim().is_empty());
    // The client is named by its user agent, or by its address when it sent none.
    let who = row
        .user_agent
        .as_deref()
        .filter(|a| !a.trim().is_empty())
        .or(ip);
    if let Some(who) = who {
        json_set(
            &mut client,
            "who",
            json!({ "identifier": { "value": who } }),
        );
    }
    if let Some(ip) = ip {
        json_set(
            &mut client,
            "network",
            json!({ "address": ip, "type": "2" }),
        );
    }
    let mut server = json!({
        "type": { "coding": [coding(server_system, server_code)] },
        "who": { "identifier": { "value": SYSTEM_NAME } },
        "requestor": false,
    });
    if let Some(addr) = server_address.filter(|a| !a.trim().is_empty()) {
        json_set(
            &mut server,
            "network",
            json!({ "address": addr, "type": "1" }),
        );
    }
    let mut agents = vec![client, server];
    if let Some(user) = row.user_id.as_deref().filter(|u| !u.trim().is_empty()) {
        agents.push(json!({
            "type": { "coding": [coding(PARTICIPATION, "IRCP")] },
            "who": { "identifier": { "value": user } },
            "requestor": true,
        }));
    }

    let mut entities = vec![json!({
        "what": what,
        "type": coding(ENTITY_TYPE, "2"),
        "role": coding(ENTITY_ROLE, "4"),
    })];
    if is_patient {
        entities.push(json!({
            "what": { "reference": format!("Patient/{}", row.entity_id) },
            "type": coding(ENTITY_TYPE, "1"),
            "role": coding(ENTITY_ROLE, "1"),
        }));
    }

    let mut event = json!({
        "resourceType": "AuditEvent",
        "id": row.id,
        "type": coding(AUDIT_TYPE, "rest"),
        "action": kind.action(),
        "recorded": row.at,
        "outcome": "0",
        "agent": agents,
        "source": { "observer": { "type": "Device", "identifier": { "value": SYSTEM_NAME } } },
        "entity": entities,
    });
    if let Some(i) = kind.interaction() {
        json_set(&mut event, "subtype", json!([coding(INTERACTION, i)]));
    }
    if let Some(name) = kind.profile_name() {
        let prefix = if is_patient { "Patient" } else { "" };
        let profile = format!("{PROFILE_BASE}IHE.BasicAudit.{prefix}{name}");
        let mut candidate = event.clone();
        json_set(
            &mut candidate,
            "meta",
            json!({ "profile": [profile.clone()] }),
        );
        if violations(&candidate).is_empty() {
            event = candidate;
        }
    }
    event
}

fn has_coding(v: &Value, system: &str, code: &str) -> bool {
    let one = |c: &Value| c["system"] == system && c["code"] == code;
    one(v) || v["coding"].as_array().is_some_and(|a| a.iter().any(one))
}

fn present(v: &Value) -> bool {
    !v.is_null()
}

/// What is wrong with an `AuditEvent` as a BALP Read, Create, Update or Delete event (and the Patient
/// variant when it names a patient entity). Empty when nothing is. See the module note on what this is.
pub fn violations(e: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut need = |ok: bool, what: &str| {
        if !ok {
            out.push(what.to_string());
        }
    };
    need(e["resourceType"] == "AuditEvent", "resourceType AuditEvent");
    need(has_coding(&e["type"], AUDIT_TYPE, "rest"), "type rest");
    // RCA-DECL-1: an absent action is checked as blank, which the next check refuses.
    let action = e["action"].as_str().unwrap_or("");
    need(
        ["R", "C", "U", "D"].contains(&action),
        "action R, C, U or D",
    );
    let wanted = match action {
        "R" => "read",
        "C" => "create",
        "U" => "update",
        "D" => "delete",
        _ => "",
    };
    need(
        e["subtype"]
            .as_array()
            .is_some_and(|s| s.iter().any(|c| has_coding(c, INTERACTION, wanted))),
        "subtype matching the action",
    );
    need(e["outcome"] == "0", "outcome 0");
    need(e["recorded"].as_str().is_some(), "recorded");

    let agents = e["agent"].as_array().cloned().unwrap_or(Vec::new()); // RCA-DECL-1: absent agents are none, which the check below refuses
    let of_type = |system: &str, code: &str| -> Vec<&Value> {
        agents
            .iter()
            .filter(|a| has_coding(&a["type"], system, code))
            .collect()
    };
    let [client_type, server_type] = roles(action);
    for (role, (system, code)) in [("client", client_type), ("server", server_type)] {
        let found = of_type(system, code);
        need(found.len() == 1, &format!("exactly one {role} agent"));
        if let Some(a) = found.first() {
            need(present(&a["who"]), &format!("{role} agent who"));
            need(present(&a["requestor"]), &format!("{role} agent requestor"));
            need(present(&a["network"]), &format!("{role} agent network"));
            need(a["media"].is_null(), &format!("{role} agent has no media"));
        }
    }
    let users = of_type(PARTICIPATION, "IRCP");
    need(users.len() <= 1, "at most one user agent");
    for u in users {
        need(present(&u["who"]), "user agent who");
        need(u["requestor"] == true, "user agent requestor true");
    }

    need(
        present(json_at(json_at(e, "source"), "observer")),
        "source.observer",
    );

    let entities = e["entity"].as_array().cloned().unwrap_or(Vec::new()); // RCA-DECL-1: absent entities are none, which the check below refuses
    let data: Vec<_> = entities
        .iter()
        .filter(|x| has_coding(&x["type"], ENTITY_TYPE, "2"))
        .collect();
    need(data.len() == 1, "exactly one data entity (type 2)");
    for d in data {
        need(present(&d["what"]), "data entity what");
        need(present(&d["role"]), "data entity role");
    }
    for x in &entities {
        need(
            x["name"].is_null() || x["query"].is_null(),
            "entity has not both name and query",
        );
    }
    // The Patient variants add a patient entity; an event with one must carry it complete.
    let patients: Vec<_> = entities
        .iter()
        .filter(|x| has_coding(&x["type"], ENTITY_TYPE, "1"))
        .collect();
    need(patients.len() <= 1, "at most one patient entity");
    for p in patients {
        need(
            json_at(json_at(p, "what"), "reference")
                .as_str()
                .is_some_and(|r| r.starts_with("Patient/")),
            "patient entity what is a Patient",
        );
        need(
            has_coding(&p["role"], ENTITY_ROLE, "1"),
            "patient entity role 1",
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use uuid::Uuid;

    fn row(entity_type: &str, action: &str, old: Option<Value>, new: Option<Value>) -> Entry {
        Entry {
            id: Uuid::new_v4(),
            entity_type: entity_type.into(),
            entity_id: Uuid::new_v4(),
            action: action.into(),
            old_value: old,
            new_value: new,
            user_id: Some("dr-evans".into()),
            user_ip: Some("10.0.0.7".into()),
            user_agent: Some("pas-ui/1".into()),
            reason_code: None,
            context: None,
            at: Timestamp::now(),
        }
    }

    fn profile(e: &Value) -> Option<&str> {
        e["meta"]["profile"][0].as_str()
    }

    #[test]
    fn a_read_of_a_patient_is_a_patient_read_event() {
        let r = row("patient", "read", None, None);
        let e = to_audit_event(&r, Some("pas-1"));
        assert_eq!(e["action"], "R");
        assert_eq!(e["subtype"][0]["code"], "read");
        assert_eq!(
            profile(&e),
            Some(
                "https://profiles.ihe.net/ITI/BALP/StructureDefinition/IHE.BasicAudit.PatientRead"
            )
        );
        assert!(violations(&e).is_empty(), "{:?}", violations(&e));
        assert_eq!(
            e["entity"][1]["what"]["reference"],
            format!("Patient/{}", r.entity_id)
        );
    }

    #[test]
    fn a_search_read_exports_as_a_plain_read_that_names_no_patient() {
        // OFH-2: a batch read is audited under entity type patient_search with the nil id and the parameter
        // names in the context. It is not a read of one patient, so it must not claim the Patient profile
        // or point at a Patient resource.
        let mut r = row("patient_search", "read", None, None);
        r.entity_id = Uuid::nil();
        r.context = Some(json!({
            "route": "/api/patients/search", "status": 200, "query_params": ["family", "given"]
        }));
        let e = to_audit_event(&r, Some("pas-1"));
        assert_eq!(e["action"], "R");
        assert!(violations(&e).is_empty(), "{:?}", violations(&e));
        assert!(
            !e.to_string().contains("PatientRead") && !e.to_string().contains("\"Patient/"),
            "{e}"
        );
        assert_eq!(
            e["entity"][0]["what"]["reference"],
            format!("urn:uuid:{}", Uuid::nil())
        );
    }

    #[test]
    fn create_update_and_delete_follow_the_old_and_new_values() {
        let v = Some(json!({"a": 1}));
        for (old, new, action, sub, profile_name) in [
            (None, v.clone(), "C", "create", "IHE.BasicAudit.Create"),
            (v.clone(), v.clone(), "U", "update", "IHE.BasicAudit.Update"),
            (v.clone(), None, "D", "delete", "IHE.BasicAudit.Delete"),
        ] {
            let e = to_audit_event(&row("appointment", "x", old, new), Some("pas-1"));
            assert_eq!(e["action"], action);
            assert_eq!(e["subtype"][0]["code"], sub);
            assert!(profile(&e).unwrap().ends_with(profile_name));
            assert!(violations(&e).is_empty(), "{:?}", violations(&e));
        }
    }

    #[test]
    fn a_row_that_cannot_meet_the_profile_is_exported_without_the_claim() {
        // No client address, no server address, and no user.
        let mut r = row("appointment", "x", None, Some(json!({})));
        r.user_ip = None;
        r.user_id = None;
        let e = to_audit_event(&r, None);
        assert_eq!(profile(&e), None);
        let v = violations(&e);
        assert!(
            v.iter().any(|s| s.contains("client agent network")),
            "{v:?}"
        );
        assert!(
            v.iter().any(|s| s.contains("server agent network")),
            "{v:?}"
        );
        // A domain verb with no values is an Execute event: no subtype, no claim.
        let e = to_audit_event(&row("support_flag", "raise", None, None), Some("pas-1"));
        assert_eq!(e["action"], "E");
        assert_eq!(profile(&e), None);
        assert!(e["subtype"].is_null());
        assert!(!violations(&e).is_empty());
        // An entity with no FHIR type is referenced by urn:uuid.
        assert!(
            e["entity"][0]["what"]["reference"]
                .as_str()
                .unwrap()
                .starts_with("urn:uuid:")
        );
    }

    #[test]
    fn the_checker_catches_a_broken_event() {
        let mut e = to_audit_event(&row("patient", "read", None, None), Some("pas-1"));
        assert!(violations(&e).is_empty());
        e["outcome"] = json!("4");
        e["agent"][2]["requestor"] = json!(false);
        e["entity"][1]["role"] = json!({"system": ENTITY_ROLE, "code": "4"});
        let v = violations(&e);
        assert!(v.contains(&"outcome 0".to_string()), "{v:?}");
        assert!(
            v.contains(&"user agent requestor true".to_string()),
            "{v:?}"
        );
        assert!(v.contains(&"patient entity role 1".to_string()), "{v:?}");
    }

    /// The codes of the published profiles (`ihe.iti.balp#1.1.4`), written out: the maker and the checker share
    /// `roles`, so neither would notice the two swapped.
    #[test]
    fn the_agents_carry_the_published_codes_for_each_action() {
        let v = Some(json!({"a": 1}));
        let dicom = "http://dicom.nema.org/resources/ontology/DCM";
        let provenance = "http://terminology.hl7.org/CodeSystem/provenance-participant-type";
        for (action, old, new, client, server) in [
            ("read", None, None, "110152", (dicom, "110153")),
            ("x", None, v.clone(), "110153", (dicom, "110152")),
            ("x", v.clone(), v.clone(), "110153", (dicom, "110152")),
            ("x", v.clone(), None, "110150", (provenance, "custodian")),
        ] {
            let e = to_audit_event(&row("patient", action, old, new), Some("pas-1"));
            let code = |n: usize| e["agent"][n]["type"]["coding"][0].clone();
            assert_eq!(code(0), json!({"system": dicom, "code": client}));
            assert_eq!(code(1), json!({"system": server.0, "code": server.1}));
        }
    }

    #[test]
    fn each_constraint_is_checked_on_its_own() {
        let good = to_audit_event(&row("patient", "read", None, None), Some("pas-1"));
        let other = json!({"system": "urn:other", "code": "rest"});
        for (inside, key, value, wrong) in [
            (
                "",
                "resourceType",
                json!("Bundle"),
                "resourceType AuditEvent",
            ),
            ("", "type", other, "type rest"),
            ("", "type", coding(AUDIT_TYPE, "x"), "type rest"),
            (
                "/subtype/0",
                "code",
                json!("create"),
                "subtype matching the action",
            ),
            ("", "outcome", json!("4"), "outcome 0"),
            ("", "recorded", Value::Null, "recorded"),
            ("/agent/0", "type", Value::Null, "exactly one client agent"),
            ("/agent/1", "type", Value::Null, "exactly one server agent"),
            ("/agent/0", "who", Value::Null, "client agent who"),
            (
                "/agent/0",
                "requestor",
                Value::Null,
                "client agent requestor",
            ),
            ("/agent/0", "network", Value::Null, "client agent network"),
            ("/agent/0", "media", json!({}), "client agent has no media"),
            ("/agent/1", "who", Value::Null, "server agent who"),
            ("/agent/2", "who", Value::Null, "user agent who"),
            (
                "/agent/2",
                "requestor",
                json!(false),
                "user agent requestor true",
            ),
            ("/source", "observer", Value::Null, "source.observer"),
            (
                "/entity/0",
                "type",
                Value::Null,
                "exactly one data entity (type 2)",
            ),
            ("/entity/0", "what", Value::Null, "data entity what"),
            ("/entity/0", "role", Value::Null, "data entity role"),
            (
                "/entity/1/what",
                "reference",
                json!("Group/1"),
                "patient entity what is a Patient",
            ),
            ("/entity/1", "role", Value::Null, "patient entity role 1"),
        ] {
            let mut e = good.clone();
            json_set(e.pointer_mut(inside).unwrap(), key, value);
            assert_eq!(violations(&e), [wrong], "{inside} {key}");
        }
        // An unknown action has no interaction to match either.
        let mut e = good.clone();
        json_set(&mut e, "action", json!("E"));
        assert_eq!(
            violations(&e),
            ["action R, C, U or D", "subtype matching the action"]
        );
        // A name or a query is allowed, not both.
        let mut e = good.clone();
        json_set(e.pointer_mut("/entity/0").unwrap(), "name", json!("n"));
        assert!(violations(&e).is_empty());
        json_set(e.pointer_mut("/entity/0").unwrap(), "query", json!("q"));
        assert_eq!(violations(&e), ["entity has not both name and query"]);
    }

    #[test]
    fn nothing_that_must_be_alone_may_be_there_twice() {
        let good = to_audit_event(&row("patient", "read", None, None), Some("pas-1"));
        for (list, n, wrong) in [
            ("agent", 0, "exactly one client agent"),
            ("agent", 1, "exactly one server agent"),
            ("agent", 2, "at most one user agent"),
            ("entity", 0, "exactly one data entity (type 2)"),
            ("entity", 1, "at most one patient entity"),
        ] {
            let mut e = good.clone();
            let again = e[list][n].clone();
            e[list].as_array_mut().unwrap().push(again);
            assert_eq!(violations(&e), [wrong]);
        }
    }

    #[test]
    fn a_blank_address_or_name_counts_as_none() {
        let mut r = row("encounter", "read", None, None);
        r.user_agent = Some(" ".into());
        let e = to_audit_event(&r, Some(" "));
        // The client is then named by its address.
        assert_eq!(e["agent"][0]["who"]["identifier"]["value"], "10.0.0.7");
        assert!(e["agent"][1]["network"].is_null());
        r.user_ip = Some(" ".into());
        r.user_id = Some(" ".into());
        let e = to_audit_event(&r, None);
        assert!(e["agent"][0]["who"].is_null() && e["agent"][0]["network"].is_null());
        assert_eq!(e["agent"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_kind_fhir_knows_is_referenced_by_its_type() {
        for (kind, name) in [
            ("patient", "Patient"),
            ("appointment", "Appointment"),
            ("encounter", "Encounter"),
            ("slot", "Slot"),
        ] {
            let r = row(kind, "read", None, None);
            let e = to_audit_event(&r, None);
            assert_eq!(
                e["entity"][0]["what"]["reference"],
                format!("{name}/{}", r.entity_id)
            );
        }
    }
}
