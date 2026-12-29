//! Patient view-models — sourced from upstream `person-service` over HTTP.
//!
//! v0.1 read these straight from the local `patients` table. v0.2 (paired
//! with PAS v0.44.0 Option C identity delegation) drops that table and
//! moves identity to `person-service`. These helpers now wrap
//! [`crate::services::person_api`] and translate the upstream `Person`
//! shape into the [`PatientCard`] / [`PatientDetail`] view-models the
//! templates already render — so the controllers and templates stay
//! unchanged.

use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::services::pas_api::record_shown;
use crate::services::person_api::{self, PersonApiError, UpstreamPerson};
use patient_administration_system_domain::communication::names::{self, PersonName};
use patient_administration_system_domain::communication::{contact_points, postal};

#[derive(Serialize, Debug)]
pub struct PatientCard {
    pub id: Uuid,
    pub family: String,
    pub given: String,
    /// Display label for `<option>` pickers without stray commas for mononyms or unsplit names (QUAL-40).
    pub picker_name: String,
    pub gender: String,
    pub birth_date: Option<String>,
    pub active: bool,
}

#[derive(Serialize, Debug)]
pub struct PatientDetail {
    pub id: Uuid,
    pub family: String,
    pub given: String,
    /// The given names after the first.
    pub middle: String,
    /// Full display name for headings and page titles, including mononyms (QUAL-40).
    pub display_name: String,
    /// What to call them, when it is not their first given name (FR-283).
    pub goes_by: Option<String>,
    pub gender: String,
    pub birth_date: Option<String>,
    pub active: bool,
    pub deceased: bool,
    pub marital_status: Option<String>,
    /// The hospital's own number, only when the record says that it is one (FND-98).
    pub mrn: Option<String>,
    /// Every other number, each with the name its record gives it.
    pub other_identifiers: Vec<Identifier>,
    pub primary_phone: Option<String>,
    pub primary_email: Option<String>,
    pub primary_address: Option<String>,
}

/// A number that names the person, and what kind the record says it is.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Identifier {
    pub kind: Option<String>,
    pub value: String,
}

/// The most patients a form's picker offers, and the most the patient list shows. `person-service` gives no total,
/// so a list of exactly this many is said to have stopped there (TST-11).
pub const PICKER_PATIENTS: u32 = 200;
pub const LISTED_PATIENTS: u32 = 100;

/// List active patients (capped at `limit`) from `person-service`.
/// `None`, and a warning, when it cannot be read: the page must say so, since a page that says "No patients yet"
/// invites staff to register someone who is registered already (FND-93). Nor when the PAS cannot record that `page`
/// showed them (FND-94).
pub async fn list_active_patients(limit: u32, page: &str) -> Option<Vec<PatientCard>> {
    let read = async {
        let persons = person_api::list_persons(limit).await?;
        let ids: Vec<Uuid> = persons.iter().map(|p| p.id).collect();
        record_shown(page, &ids).await?;
        Ok::<_, PersonApiError>(persons)
    };
    match read.await {
        Ok(persons) => {
            let mut cards: Vec<PatientCard> = persons.into_iter().map(person_to_card).collect();
            sort_cards(&mut cards);
            Some(cards)
        }
        Err(e) => {
            tracing::warn!(error = %e, "the patient list could not be read, or the read not recorded");
            None
        }
    }
}

/// Most distinct people `names_for` asks person-service about in one call.
const NAMES_FOR_LIMIT: usize = 500;
/// Maximum concurrent HTTP requests to person-service per `names_for` call.
const NAMES_FOR_CONCURRENCY: usize = 8;

/// Display names (`family`, and `given` as [`given_shown`] has it) for a set of people, fetched from
/// `person-service` (the local `patients` table no longer exists).
/// A person the service cannot answer for is left out of the map, so a
/// caller shows "unknown" rather than failing the whole page.
///
/// # Errors
///
/// Fails when the PAS cannot record that `page` showed these people (FND-94): the page is then not shown.
pub async fn names_for(ids: &[Uuid], page: &str) -> axa::Result<HashMap<Uuid, (String, String)>> {
    let mut unique: Vec<Uuid> = ids.to_vec();
    unique.sort();
    unique.dedup();
    record_shown(page, &unique).await.map_err(|e| {
        tracing::warn!(error = %e, page, "a read could not be recorded, so the page is not shown");
        not_recorded()
    })?;
    unique.truncate(NAMES_FOR_LIMIT);
    let sem = Arc::new(Semaphore::new(NAMES_FOR_CONCURRENCY));
    // `axa::tracing::spawn`, so that each lookup keeps the request's id (AXA-6).
    let tasks: Vec<_> = unique
        .into_iter()
        .map(|id| {
            let sem = sem.clone();
            axa::tracing::spawn(async move {
                let _permit = sem.acquire_owned().await;
                (id, person_api::get_person(id).await)
            })
        })
        .collect();
    let mut out = HashMap::new();
    for task in tasks {
        match task.await {
            Ok((id, Ok(Some(p)))) => {
                let name = name_of(&p);
                let given = given_shown(&name);
                out.insert(id, (name.family, given));
            }
            Ok((_, Ok(None))) => {}
            Ok((_, Err(e))) => {
                tracing::warn!(error = %e, "names_for: person-service lookup failed");
            }
            Err(e) => tracing::warn!(error = %e, "names_for: lookup task failed"),
        }
    }
    Ok(out)
}

/// The answer when who looked cannot be recorded: nothing is shown.
pub fn not_recorded() -> axa::Error {
    axa::Error::with_detail(
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "This page shows patients, and who looked at it cannot be recorded just now. Try again in a few minutes.",
    )
}

/// Fetch one patient by id. Maps:
/// - `Ok(Some(_))` → `Ok(Some(detail))`
/// - `Ok(None)` (upstream 404) → `Ok(None)`
/// - transport / status error, or a read that the PAS cannot record → `Err`
pub async fn find_patient_by_id(id: Uuid) -> Result<Option<PatientDetail>, PersonApiError> {
    let Some(person) = person_api::get_person(id).await? else {
        return Ok(None);
    };
    record_shown("/patients/{id}", &[id]).await?;
    Ok(Some(person_to_detail(person, contact_points::today())))
}

/// Sort patient cards by family name when present, or by the single/given name for mononyms and unsplit names
/// so they do not cluster together at the top under an empty key (QUAL-40 finding 10).
pub fn sort_cards(cards: &mut [PatientCard]) {
    cards.sort_by(|a, b| {
        let key = |c: &PatientCard| {
            let primary = if c.family.is_empty() {
                c.given.as_str()
            } else {
                c.family.as_str()
            };
            let secondary = if c.family.is_empty() {
                ""
            } else {
                c.given.as_str()
            };
            (primary.to_lowercase(), secondary.to_lowercase(), c.id)
        };
        key(a).cmp(&key(b))
    });
}

fn picker_label(family: &str, given: &str, id: Uuid) -> String {
    match (family.is_empty(), given.is_empty()) {
        (false, false) => format!("{family}, {given}"),
        (false, true) => family.to_string(),
        (true, false) => given.to_string(),
        (true, true) => id.to_string(),
    }
}

fn person_to_card(p: UpstreamPerson) -> PatientCard {
    let name = name_of(&p);
    let given = given_shown(&name);
    let picker_name = picker_label(&name.family, &given, p.id);
    PatientCard {
        id: p.id,
        given,
        family: name.family,
        picker_name,
        gender: p.gender.unwrap_or(String::new()), // RCA-DECL-1: an absent gender shows blank
        birth_date: p.birth_date,
        active: p.active.unwrap_or(true),
    }
}

/// The telephone number, the email address and the address are the ones a message or a letter would use on `today`: never one
/// the record marks old or outside its period (FR-250, FND-98).
fn person_to_detail(p: UpstreamPerson, today: jiff::civil::Date) -> PatientDetail {
    let name = name_of(&p);
    let (mrn, other_identifiers) = identifiers(p.identifiers.as_ref(), today);
    let points = serde_json::json!({ "telecom": p.telecom });
    let primary_phone = contact_points::choose(&points, contact_points::Kind::Phone, today);
    let primary_email = contact_points::choose(&points, contact_points::Kind::Email, today);
    let primary_address = p
        .addresses
        .as_ref()
        .and_then(|a| postal::choose(a, today))
        .map(|a| a.one_line())
        .filter(|a| !a.is_empty());
    let given = first_shown(&name);
    let display_name = {
        let parts: Vec<&str> = [given.as_str(), name.middle.as_str(), name.family.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        if parts.is_empty() {
            p.id.to_string()
        } else {
            parts.join(" ")
        }
    };
    PatientDetail {
        id: p.id,
        given,
        middle: name.middle,
        display_name,
        goes_by: name.goes_by.map(|n| n.given),
        family: name.family,
        gender: p.gender.unwrap_or(String::new()), // RCA-DECL-1: an absent gender shows blank
        birth_date: p.birth_date,
        active: p.active.unwrap_or(true),
        deceased: p.deceased.unwrap_or(false),
        marital_status: p.marital_status,
        mrn,
        other_identifiers,
        primary_phone,
        primary_email,
        primary_address,
    }
}

/// The person's name, read as the PAS reads it for a message (FR-283).
fn name_of(p: &UpstreamPerson) -> PersonName {
    let mut record = serde_json::Map::new();
    for (key, value) in [
        ("name", &p.name),
        ("names", &p.names),
        ("additional_names", &p.additional_names),
    ] {
        if let Some(value) = value {
            record.insert(key.to_string(), value.clone());
        }
    }
    names::read(&record, contact_points::today())
}

/// The first given name, or the whole of a name that has no parts.
fn first_shown(name: &PersonName) -> String {
    if name.given.is_empty() && name.family.is_empty() {
        name.text.clone()
    } else {
        name.given.clone()
    }
}

/// Every given name, then the one they go by when it is not the first: staff call a patient by that.
fn given_shown(name: &PersonName) -> String {
    let mut shown = first_shown(name);
    if !name.middle.is_empty() {
        shown.push(' ');
        shown.push_str(&name.middle);
    }
    if let Some(n) = &name.goes_by {
        shown.push_str(&format!(" (goes by {})", n.given));
    }
    shown.trim_start().to_string()
}

/// The hospital's number and the others, as the record has them on `today`. A number is the hospital's (`MR`, or
/// person-service's `MRN`) only when the record says so, by its `type` or a `system` that is a type.
fn identifiers(
    v: Option<&serde_json::Value>,
    today: jiff::civil::Date,
) -> (Option<String>, Vec<Identifier>) {
    let text = |i: &serde_json::Value, key: &str| {
        i.get(key)
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let mut mrn = None;
    let mut others = Vec::new();
    for i in v.and_then(|v| v.as_array()).into_iter().flatten() {
        let Some(value) = text(i, "value").filter(|_| contact_points::usable(i, today)) else {
            continue;
        };
        let kind = text(i, "type")
            // person-service's own word for it (FND-144). `OTHER` says nothing, and the system may.
            .or_else(|| text(i, "identifier_type").filter(|t| t != "OTHER"))
            .or_else(|| text(i, "system"));
        let hospitals = kind
            .as_deref()
            .is_some_and(|k| k.eq_ignore_ascii_case("MR") || k.eq_ignore_ascii_case("MRN"));
        if hospitals && mrn.is_none() {
            mrn = Some(value);
        } else {
            others.push(Identifier { kind, value });
        }
    }
    (mrn, others)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_person(extra: serde_json::Value) -> UpstreamPerson {
        let mut v = json!({ "id": Uuid::new_v4().to_string() });
        if let (serde_json::Value::Object(m), serde_json::Value::Object(extra_m)) = (&mut v, extra)
        {
            for (k, val) in extra_m {
                m.insert(k, val);
            }
        }
        serde_json::from_value(v).expect("parse")
    }

    #[test]
    fn person_to_card_extracts_family_and_given() {
        let p = make_person(json!({
            "name": { "family": "Doe", "given": ["Jane", "M"] },
            "gender": "female",
            "birth_date": "1990-01-15"
        }));
        let card = person_to_card(p);
        assert_eq!(card.family, "Doe");
        assert_eq!(card.given, "Jane M");
        assert_eq!(card.gender, "female");
        assert_eq!(card.birth_date.as_deref(), Some("1990-01-15"));
        assert!(card.active);
    }

    #[test]
    fn person_to_detail_finds_mrn_and_phone() {
        let p = make_person(json!({
            "name": { "family": "Doe", "given": ["Jane"] },
            "identifiers": [{ "type": "MRN", "value": "MRN-99" }],
            "telecom": [{ "system": "phone", "value": "(555)555-0100" }]
        }));
        let d = person_to_detail(p, jiff::civil::date(2026, 12, 23));
        assert_eq!(d.mrn.as_deref(), Some("MRN-99"));
        assert_eq!(d.primary_phone.as_deref(), Some("(555)555-0100"));
    }

    #[test]
    fn person_to_detail_address_handles_fhir_line_array() {
        let p = make_person(json!({
            "addresses": [{ "line": ["123 Elm"], "city": "Springfield" }]
        }));
        let d = person_to_detail(p, jiff::civil::date(2026, 12, 23));
        assert_eq!(d.primary_address.as_deref(), Some("123 Elm, Springfield"));
    }

    #[test]
    fn person_to_detail_address_handles_legacy_line1() {
        let p = make_person(json!({
            "addresses": [{ "line1": "Old Field" }]
        }));
        let d = person_to_detail(p, jiff::civil::date(2026, 12, 23));
        assert_eq!(d.primary_address.as_deref(), Some("Old Field"));
    }

    /// FND-98: a number is the hospital's only when the record says so, and one no longer in use is not shown.
    #[test]
    fn a_number_is_named_by_its_type_and_never_by_its_place() {
        let d = person_to_detail(
            make_person(json!({
                "identifiers": [
                    { "type": "NH", "value": "999" },
                    { "value": "unnamed" },
                    { "system": "mr", "value": " H-1 " },
                    { "type": "MRN", "value": "H-2" },
                    { "type": "MRN", "value": "H-0", "period": { "end": "2020" } },
                    { "type": "PPN", "value": " " },
                ]
            })),
            jiff::civil::date(2026, 12, 23),
        );
        assert_eq!(d.mrn.as_deref(), Some("H-1"));
        let others: Vec<(Option<&str>, &str)> = d
            .other_identifiers
            .iter()
            .map(|i| (i.kind.as_deref(), i.value.as_str()))
            .collect();
        assert_eq!(
            others,
            [(Some("NH"), "999"), (None, "unnamed"), (Some("MRN"), "H-2")]
        );
    }

    /// FND-144: person-service names the type `identifier_type`.
    #[test]
    fn a_number_is_named_by_the_type_that_person_service_gives() {
        let d = person_to_detail(
            make_person(json!({
                "identifiers": [
                    { "identifier_type": "MRN", "system": "HOSP", "value": "H-1" },
                    { "identifier_type": "OTHER", "system": "NH", "value": "999" },
                ]
            })),
            jiff::civil::date(2026, 12, 23),
        );
        assert_eq!(d.mrn.as_deref(), Some("H-1"));
        assert_eq!(d.other_identifiers[0].kind.as_deref(), Some("NH"));
    }

    #[test]
    fn empty_name_yields_empty_strings() {
        let p = make_person(json!({}));
        let card = person_to_card(p);
        assert_eq!(card.family, "");
        assert_eq!(card.given, "");
    }

    #[test]
    fn name_parts_and_telecom_handle_array_fallback_and_non_object_shapes() {
        let p = make_person(json!({
            "names": [{ "family": "Evans", "given": ["Sian", 42] }],
            "telecom": [
                { "system": "fax", "value": "000" },
                { "system": "email", "value": "sian@example.nhs.wales" }
            ],
            "deceased": true,
            "marital_status": "M"
        }));
        let d = person_to_detail(p, jiff::civil::date(2026, 12, 23));
        assert_eq!(d.family, "Evans");
        assert_eq!(d.given, "Sian");
        assert!(d.primary_phone.is_none());
        assert_eq!(d.primary_email.as_deref(), Some("sian@example.nhs.wales"));
        assert!(d.deceased);
        assert_eq!(d.marital_status.as_deref(), Some("M"));

        let scalar_name = make_person(json!({ "name": "not-an-object" }));
        let c = person_to_card(scalar_name);
        assert_eq!(c.family, "");
        assert_eq!(
            c.given, "not-an-object",
            "a name nobody split is shown whole"
        );
    }

    /// FR-283: staff see the whole name, and what to call the person.
    #[test]
    fn a_person_who_goes_by_their_middle_name_is_shown_with_it() {
        let marie = || {
            make_person(json!({
                "name": { "family": "Doe", "given": ["Jane", "Marie", "Anne"] },
                "additional_names": [{ "use_type": "usual", "family": "Doe", "given": ["Marie"] }]
            }))
        };
        assert_eq!(
            person_to_card(marie()).given,
            "Jane Marie Anne (goes by Marie)"
        );
        let d = person_to_detail(marie(), jiff::civil::date(2026, 12, 25));
        assert_eq!(
            (d.given.as_str(), d.middle.as_str()),
            ("Jane", "Marie Anne")
        );
        assert_eq!(d.goes_by.as_deref(), Some("Marie"));
    }

    #[test]
    fn mononyms_and_unsplit_names_format_and_sort_without_assuming_a_family_name() {
        let suharto = person_to_card(make_person(json!({ "name": { "text": "Suharto" } })));
        let ada = person_to_card(make_person(
            json!({ "name": { "family": "Lovelace", "given": ["Ada"] } }),
        ));
        let zoe = person_to_card(make_person(json!({ "name": { "family": "Zhou" } })));
        let blank = person_to_card(make_person(json!({})));
        assert_eq!(suharto.picker_name, "Suharto");
        assert_eq!(ada.picker_name, "Lovelace, Ada");
        assert_eq!(zoe.picker_name, "Zhou");
        assert_eq!(blank.picker_name, blank.id.to_string());

        let mut cards = vec![zoe, suharto, ada];
        sort_cards(&mut cards);
        let order: Vec<&str> = cards.iter().map(|c| c.picker_name.as_str()).collect();
        assert_eq!(order, ["Lovelace, Ada", "Suharto", "Zhou"]);

        let detail = person_to_detail(
            make_person(json!({ "name": { "text": "Suharto" } })),
            jiff::civil::date(2026, 12, 29),
        );
        assert_eq!(detail.display_name, "Suharto");
    }
}
