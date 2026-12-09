//! FHIR Bulk Data export (OEMR-7): §GET /fhir/$export§ of the resources this service holds, as NDJSON, built as an export
//! job (see [§super§]).
//!
//! **What is exported.** §Appointment§, §Encounter§, §Slot§ and §Schedule§, mapped as the R5 reads map them, changed by
//! the request's time and, with §_since§, after it. Patients are held by the person service, not here.
//!
//! **Privacy.** A warehouse export is not direct care (CAP-11), so each reference to a patient is replaced by a
//! pseudonym, stable under one §PAS_EXPORT_KEY§ and not reversible without it, and free text (an appointment's or an
//! encounter's §reason§) is left out. An identified export would need a recorded legal basis; it is not offered.
//!
//! **Not built:** §_typeFilter§, §_elements§, patient- and group-level export, §includeAssociatedData§, the list of
//! deleted resources, and SMART Backend Services sign-in (OEMR-8 is undecided): a service token or an administrator may
//! export, as for the other exports.

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Job, Keys};
use crate::api::fhir::r5;
use crate::db::sql::Pool;
use crate::{Error, Result};

/// The job kind.
pub const KIND: &str = "fhir_bulk";

/// The resource types this export offers, in the order they are built.
pub const TYPES: [&str; 4] = ["Appointment", "Encounter", "Slot", "Schedule"];

/// Rows read at a time.
const PAGE: i64 = 1000;

/// Resources in one file at most.
pub const FILE_MAX: usize = 10_000;

/// What a kick-off asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Params {
    pub types: Vec<String>,
    pub since: Option<Timestamp>,
}

impl Params {
    pub fn to_json(&self) -> Value {
        json!({ "types": self.types, "since": self.since })
    }

    pub fn from_json(v: &Value) -> Result<Self> {
        let types = v["types"]
            .as_array()
            .ok_or_else(|| Error::internal("export params without types".to_string()))?
            .iter()
            .filter_map(|t| t.as_str().map(str::to_string))
            .collect();
        let since = match v["since"].as_str() {
            Some(s) => Some(
                s.parse()
                    .map_err(|e| Error::internal(format!("export since: {e}")))?,
            ),
            None => None,
        };
        Ok(Self { types, since })
    }
}

/// Read a kick-off's query. Every parameter this export does not honour is refused rather than ignored, so a
/// client never receives less than it asked for without being told.
pub fn parse(query: &BTreeMap<String, String>) -> Result<Params> {
    let mut types = Vec::new();
    let mut since = None;
    for (k, v) in query {
        match k.as_str() {
            "_outputFormat" => {
                if !matches!(
                    v.as_str(),
                    "application/fhir+ndjson" | "application/ndjson" | "ndjson"
                ) {
                    return Err(Error::validation(format!(
                        "_outputFormat {v} is not supported; use application/fhir+ndjson"
                    )));
                }
            }
            "_type" => {
                for t in v.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                    if !TYPES.contains(&t) {
                        return Err(Error::validation(format!(
                            "_type {t} is not exported; these are: {}",
                            TYPES.join(", ")
                        )));
                    }
                    if !types.iter().any(|x: &String| x == t) {
                        types.push(t.to_string());
                    }
                }
            }
            "_since" => {
                let at: Timestamp = v
                    .parse()
                    .map_err(|_| Error::validation(format!("_since {v} is not a FHIR instant")))?;
                if at > Timestamp::now() {
                    return Err(Error::validation("_since is in the future".to_string()));
                }
                since = Some(at);
            }
            other => {
                return Err(Error::validation(format!(
                    "{other} is not supported by this export"
                )));
            }
        }
    }
    if types.is_empty() {
        types = TYPES.iter().map(|t| (*t).to_string()).collect();
    }
    // Build in the fixed order whatever order they were asked in.
    types.sort_by_key(|t| TYPES.iter().position(|x| x == t));
    Ok(Params { types, since })
}

/// Replace every reference to a patient with its pseudonym and drop free text, in place.
pub fn deidentify(resource: &mut Value, keys: &Keys) -> Result<()> {
    if let Some(map) = resource.as_object_mut() {
        map.remove("reason");
    }
    pseudonymise(resource, keys)
}

fn pseudonymise(v: &mut Value, keys: &Keys) -> Result<()> {
    match v {
        Value::String(s) => {
            if let Some(id) = s.strip_prefix("Patient/") {
                let person: Uuid = id.parse().map_err(|_| {
                    Error::internal("a patient reference that is not an id".to_string())
                })?;
                *s = format!("Patient/{}", keys.pseudonym(person)?);
            }
        }
        Value::Array(items) => {
            for i in items {
                pseudonymise(i, keys)?;
            }
        }
        Value::Object(map) => {
            for (_, i) in map.iter_mut() {
                pseudonymise(i, keys)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// One page of a type, as resources, and the last id read.
async fn page(
    db: &Pool,
    ty: &str,
    params: &Params,
    until: Timestamp,
    after: Option<Uuid>,
) -> Result<(Vec<Value>, Option<Uuid>)> {
    let since = params.since;
    Ok(match ty {
        "Appointment" => {
            let rows = crate::db::repositories::appointment::list_for_export(
                db, since, until, after, PAGE,
            )
            .await?;
            (
                rows.iter().map(r5::appointment).collect(),
                rows.last().map(|r| r.id),
            )
        }
        "Encounter" => {
            let rows =
                crate::db::repositories::encounter::list_for_export(db, since, until, after, PAGE)
                    .await?;
            (
                rows.iter().map(r5::encounter).collect(),
                rows.last().map(|r| r.id),
            )
        }
        "Slot" => {
            let rows =
                crate::db::repositories::slot::list_for_export(db, since, until, after, PAGE)
                    .await?;
            (
                rows.iter().map(r5::slot).collect(),
                rows.last().map(|r| r.id),
            )
        }
        "Schedule" => {
            let rows =
                crate::db::repositories::schedule::list_for_export(db, since, until, after, PAGE)
                    .await?;
            (
                rows.iter().map(r5::schedule).collect(),
                rows.last().map(|r| r.id),
            )
        }
        other => return Err(Error::internal(format!("export type {other}"))),
    })
}

/// Build the job's files: each type in pages, deidentified, sealed every [§FILE_MAX§] resources.
pub async fn build(db: &Pool, keys: &Keys, job: &Job) -> Result<()> {
    let params = Params::from_json(&job.params)?;
    let mut seq: i32 = 0;
    for ty in &params.types {
        let mut after = None;
        let mut buf = Vec::new();
        let mut in_buf: usize = 0;
        loop {
            let (resources, last) = page(db, ty, &params, job.transaction_time, after).await?;
            if resources.is_empty() {
                break;
            }
            for mut r in resources {
                deidentify(&mut r, keys)?;
                serde_json::to_writer(&mut buf, &r)
                    .map_err(|e| Error::internal(format!("ndjson: {e}")))?;
                buf.push(b'\n');
                in_buf = in_buf
                    .checked_add(1)
                    .ok_or_else(|| Error::internal("file count".to_string()))?;
                if in_buf == FILE_MAX {
                    seq = seq
                        .checked_add(1)
                        .ok_or_else(|| Error::internal("file number".to_string()))?;
                    let count =
                        i64::try_from(in_buf).map_err(|e| Error::internal(e.to_string()))?;
                    super::add_file(db, keys, job.id, seq, ty, count, &buf).await?;
                    buf.clear();
                    in_buf = 0;
                }
            }
            after = last;
        }
        if in_buf > 0 {
            seq = seq
                .checked_add(1)
                .ok_or_else(|| Error::internal("file number".to_string()))?;
            let count = i64::try_from(in_buf).map_err(|e| Error::internal(e.to_string()))?;
            super::add_file(db, keys, job.id, seq, ty, count, &buf).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn a_kick_off_with_no_parameters_asks_for_every_type() {
        let p = parse(&q(&[])).unwrap();
        assert_eq!(p.types, TYPES.to_vec());
        assert_eq!(p.since, None);
    }

    #[test]
    fn types_are_deduplicated_and_built_in_a_fixed_order() {
        let p = parse(&q(&[
            ("_type", "Slot,Appointment,Slot"),
            ("_outputFormat", "ndjson"),
        ]))
        .unwrap();
        assert_eq!(p.types, vec!["Appointment", "Slot"]);
        assert_eq!(Params::from_json(&p.to_json()).unwrap(), p);
    }

    #[test]
    fn what_this_export_cannot_honour_is_refused() {
        for bad in [
            ("_type", "Patient"),
            ("_outputFormat", "text/csv"),
            ("_since", "yesterday"),
            ("_since", "2999-01-01T00:00:00Z"),
            ("_typeFilter", "Appointment?status=booked"),
            ("_elements", "id"),
            ("patient", "Patient/1"),
        ] {
            assert!(parse(&q(&[bad])).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn deidentifying_replaces_patients_and_drops_free_text() {
        let keys = Keys::from_master(&[3u8; 32]).unwrap();
        let person = Uuid::new_v4();
        let mut r = json!({
            "resourceType": "Appointment",
            "subject": { "reference": format!("Patient/{person}") },
            "participant": [{ "actor": { "reference": format!("Patient/{person}") } }, { "actor": { "reference": "Practitioner/9" } }],
            "reason": [{ "concept": { "text": "chest pain, lives alone at 4 High St" } }],
        });
        deidentify(&mut r, &keys).unwrap();
        let text = r.to_string();
        assert!(!text.contains(&person.to_string()));
        assert!(!text.contains("High St"));
        assert!(text.contains("Practitioner/9"));
        let p = keys.pseudonym(person).unwrap();
        assert_eq!(r["subject"]["reference"], format!("Patient/{p}"));
        assert_eq!(
            r["participant"][0]["actor"]["reference"],
            format!("Patient/{p}")
        );
    }
}
