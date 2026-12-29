//! Part of [`super`]: master.

use super::*;
use crate::db::sql::Transact;

pub(super) fn need_worker_client(state: &AppState) -> Option<&dyn WorkerClient> {
    state.worker_client.as_deref()
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/mfn-staff",
    tag = "Hl7",
    summary = "Mfn staff",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
)]
pub async fn mfn_staff(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let msg = match parse_message(&body) {
        Ok(m) => m,
        Err(e) => return ar(&Inbound::unknown(), &e.to_string()),
    };
    let h = msh_header(&msg);
    if let Err(ack) = check_master_file(&msg, &h, "PRA") {
        return ack;
    }
    let Some(client) = need_worker_client(&state) else {
        return ae(
            &h.inbound,
            "WORKER_SERVICE_URL unset; cannot apply staff master file",
        );
    };
    let items = match master_items(&msg, &h, "STF", parse_mfe_stf) {
        Ok(items) => items,
        Err(ack) => return ack,
    };
    let up = upstream_ctx(&request_audit_ctx(&headers));
    // worker-service keeps the staff, so there is no transaction to undo. Every entry is checked before any is applied, and
    // one that fails after that says how far the file got (FR-272).
    let checked = match check_staff_items(client, &items, &up).await {
        Ok(checked) => checked,
        Err(why) => return ae(&h.inbound, &format!("no entry was applied; {why}")),
    };
    let mut applied = 0usize;
    for (item, existing) in items.iter().zip(checked) {
        if let Err(why) = apply_staff_item(client, item, existing, &up).await {
            // How far it got comes first: MSA-3 is short, and the reason can be long.
            let done = if applied == 0 {
                "no entry was applied".to_string()
            } else {
                format!(
                    "{applied} of {} entries applied, send only the rest",
                    items.len()
                )
            };
            return ae(&h.inbound, &format!("{done}; {why}"));
        }
        applied += 1;
    }
    aa(
        &h.inbound,
        Some(&format!("staff_records_applied={applied}")),
    )
}

/// The master file an MFN message is about (`MFI-1`) must be the one this endpoint takes.
fn check_master_file(
    msg: &crate::hl7v2::Message,
    h: &MshHeader,
    expected: &str,
) -> std::result::Result<(), Hl7Response> {
    let Some(mfi) = msg.segment("MFI") else {
        return Err(ae(&h.inbound, "MFI segment missing"));
    };
    // `PRA`, or as HL7 has it `PRA^Practitioner master file^HL70175` (FR-280).
    let file_id = mfi.component_text(1, 1).trim().to_ascii_uppercase();
    if file_id != expected {
        return Err(ae(
            &h.inbound,
            &format!("MFI-1 must identify the {expected} master file"),
        ));
    }
    Ok(())
}

/// Every MFE must have its own detail row. Losing a pending MFE here would
/// acknowledge a file after silently skipping an entry (FR-272).
fn master_items<T>(
    msg: &crate::hl7v2::Message,
    h: &MshHeader,
    detail: &str,
    parse: fn(&crate::hl7v2::Segment, &crate::hl7v2::Segment) -> crate::Result<T>,
) -> Result<Vec<T>, Hl7Response> {
    let incomplete = || ae(&h.inbound, &format!("MFE without following {detail}"));
    let mut items = Vec::new();
    let mut pending = None;
    for seg in &msg.segments {
        match seg.name.as_str() {
            "MFE" if pending.is_some() => return Err(incomplete()),
            "MFE" => pending = Some(seg),
            name if name == detail => {
                let mfe = pending
                    .take()
                    .ok_or_else(|| ae(&h.inbound, &format!("{detail} without preceding MFE")))?;
                items.push(parse(mfe, seg).map_err(|e| ae(&h.inbound, &client_text(&e)))?);
            }
            _ => {}
        }
    }
    if pending.is_some() {
        return Err(incomplete());
    }
    if items.is_empty() {
        return Err(ae(&h.inbound, &format!("no MFE+{detail} pairs in message")));
    }
    Ok(items)
}

/// What each entry is about, or why the file cannot be applied: an add of someone who is there, or a change or removal of
/// someone who is not. The id is the worker's now; an entry about someone an earlier one adds has none yet.
pub(super) async fn check_staff_items(
    client: &dyn WorkerClient,
    items: &[crate::hl7v2::pid_translation::StaffItem],
    up: &UpstreamUserContext,
) -> std::result::Result<Vec<Option<uuid::Uuid>>, String> {
    // A replacement added after a removal has a new upstream UUID. Never
    // carry the old one into a later update or deletion in the same file.
    #[derive(Clone, Copy)]
    enum Staff {
        Absent,
        Existing(uuid::Uuid),
        Added,
    }
    let mut there = std::collections::HashMap::new();
    let mut found = Vec::with_capacity(items.len());
    for (item, n) in items.iter().zip(1u32..) {
        let current = match there.get(item.staff_id.as_str()) {
            Some(previous) => *previous,
            None => find_staff(client, &item.staff_id, up)
                .await?
                .map_or(Staff::Absent, Staff::Existing),
        };
        let is_there = !matches!(current, Staff::Absent);
        let (needs, why) = match item.event_code.as_str() {
            "MAD" => (false, "MAD: the staff member in STF-1 already exists"),
            "MUP" => (true, "MUP: the staff member in STF-1 not found"),
            "MDL" => (true, "MDL: the staff member in STF-1 not found"),
            _ => return Err("unsupported MFN event code in MFE-1".to_owned()),
        };
        if is_there != needs {
            return Err(format!("entry {n}: {why}"));
        }
        let next = match item.event_code.as_str() {
            "MAD" => Staff::Added,
            "MDL" => Staff::Absent,
            _ => current,
        };
        there.insert(item.staff_id.as_str(), next);
        found.push(match current {
            Staff::Existing(id) => Some(id),
            _ => None,
        });
    }
    Ok(found)
}

const STAFF_SYSTEM: &str = "urn:hl7v2:staff:id";

async fn find_staff(
    client: &dyn WorkerClient,
    staff_id: &str,
    up: &UpstreamUserContext,
) -> std::result::Result<Option<uuid::Uuid>, String> {
    const LIMIT: u32 = 20;
    let hits = client
        .search(staff_id, LIMIT, up)
        .await
        .map_err(|e| format!("upstream search: {}", client_text(&e)))?;
    // A full page cannot establish that this id is unique or absent.
    if hits.len() >= usize::try_from(LIMIT).unwrap_or(usize::MAX) {
        return Err("staff search may be incomplete".to_owned());
    }
    let mut matching = hits.iter().filter(|w| worker_has_identifier(w, staff_id));
    let first = matching.next().map(|w| w.id);
    if matching.next().is_some() {
        return Err("more than one worker has the staff identifier".to_owned());
    }
    Ok(first)
}

/// Apply one checked staff record (`MAD` add, `MUP` update, `MDL` delete) through the worker service. The error is
/// the text for the ACK.
async fn apply_staff_item(
    client: &dyn WorkerClient,
    item: &crate::hl7v2::pid_translation::StaffItem,
    existing: Option<uuid::Uuid>,
    up: &UpstreamUserContext,
) -> std::result::Result<(), String> {
    let body = staff_item_to_worker_create(item);
    if item.event_code == "MAD" {
        return client
            .create(body, up)
            .await
            .map(|_| ())
            .map_err(|e| format!("upstream create: {}", client_text(&e)));
    }
    // Someone an earlier entry of this file added is found only now.
    let id = match existing {
        Some(id) => id,
        None => find_staff(client, &item.staff_id, up)
            .await?
            .ok_or_else(|| format!("{}: the staff member in STF-1 not found", item.event_code))?,
    };
    if item.event_code == "MUP" {
        client
            .update(id, body, up)
            .await
            .map(|_| ())
            .map_err(|e| format!("upstream update: {}", client_text(&e)))
    } else {
        client
            .delete(id, up)
            .await
            .map(|_| ())
            .map_err(|e| format!("upstream delete: {}", client_text(&e)))
    }
}

pub(super) fn worker_has_identifier(w: &crate::upstream::Worker, target: &str) -> bool {
    let Some(arr) = w.data.get("identifiers").and_then(|v| v.as_array()) else {
        return false;
    };
    arr.iter().any(|id| {
        id.get("system").and_then(|v| v.as_str()) == Some(STAFF_SYSTEM)
            && id.get("value").and_then(|v| v.as_str()) == Some(target)
    })
}

pub(super) fn staff_item_to_worker_create(
    item: &crate::hl7v2::pid_translation::StaffItem,
) -> WorkerCreate {
    let mut fields = serde_json::Map::new();
    let id_obj = serde_json::json!({
        "use": "official",
        "type": "Other",
        "system": STAFF_SYSTEM,
        "value": item.staff_id,
    });
    fields.insert("identifiers".into(), serde_json::Value::Array(vec![id_obj]));
    let mut name = serde_json::Map::new();
    if !item.family.is_empty() {
        name.insert(
            "family".into(),
            serde_json::Value::String(item.family.clone()),
        );
    }
    let mut given = Vec::new();
    if !item.given.is_empty() {
        given.push(serde_json::Value::String(item.given.clone()));
    }
    if let Some(m) = &item.middle {
        given.push(serde_json::Value::String(m.clone()));
    }
    if !given.is_empty() {
        name.insert("given".into(), serde_json::Value::Array(given));
    }
    if !name.is_empty() {
        fields.insert("name".into(), serde_json::Value::Object(name));
    }
    if let Some(g) = &item.gender {
        fields.insert("gender".into(), serde_json::Value::String(g.clone()));
    }
    if let Some(bd) = &item.birth_date {
        fields.insert("birth_date".into(), serde_json::Value::String(bd.clone()));
    }
    fields.insert("active".into(), serde_json::Value::Bool(item.active));
    WorkerCreate { fields }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/mfn-location",
    tag = "Hl7",
    summary = "Mfn location",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn mfn_location(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let msg = match parse_message(&body) {
        Ok(m) => m,
        Err(e) => return ar(&Inbound::unknown(), &e.to_string()),
    };
    let h = msh_header(&msg);
    if let Err(ack) = check_master_file(&msg, &h, "LOC") {
        return ack;
    }
    let items = match master_items(&msg, &h, "LOC", parse_mfe_loc) {
        Ok(items) => items,
        Err(ack) => return ack,
    };
    let audit = request_audit_ctx(&headers);
    let result = state
        .db
        .in_txn::<_, usize>(|txn| {
            Box::pin(async move {
                for item in &items {
                    apply_location_item(txn, item, &audit).await?;
                }
                Ok(items.len())
            })
        })
        .await;
    match result {
        Ok(n) => aa(&h.inbound, Some(&format!("location_records_applied={n}"))),
        Err(e) => ae(&h.inbound, &e.client_message()),
    }
}

/// Apply one bed record (`MAD` add, `MUP` update, `MDL` take out of service) in the caller's transaction.
async fn apply_location_item(
    txn: &crate::db::sql::Txn,
    item: &crate::hl7v2::pid_translation::LocationItem,
    audit: &RepoUserContext,
) -> crate::Result<()> {
    use crate::db::repositories::bed::BedRepository;
    use crate::db::repositories::facility::RoomRepository;
    use crate::models::facility::Bed;
    match item.event_code.as_str() {
        "MAD" => {
            let room_code = item.room_code.as_deref().ok_or_else(|| {
                crate::Error::validation(
                    "MFN^M05 MAD: LOC-1.2 (room code) is required to attach a new bed",
                )
            })?;
            let room = RoomRepository::find_in_facility(
                txn,
                item.ward_code.as_deref(),
                room_code,
                item.facility_code.as_deref(),
            )
            .await?
            .ok_or_else(|| crate::Error::not_found("MFN^M05 MAD: room in LOC-1.2 not found"))?;
            if BedRepository::find_by_location(txn, &item.location())
                .await?
                .is_some()
            {
                return Err(crate::Error::conflict(
                    "MAD: the bed in LOC-1.3 already exists",
                ));
            }
            let bed_name = item
                .bed_name
                .clone()
                .unwrap_or_else(|| item.bed_code.clone());
            let bed = Bed::new(room.id, bed_name, item.bed_code.clone());
            let created = BedRepository::create(txn, &bed).await?;
            AuditLogRepository::log(
                txn,
                "bed",
                created.id,
                "mad_via_hl7v2_mfn_m05",
                None,
                Some(patient_administration_system_domain::jsonx::snapshot(
                    &created,
                )),
                audit,
            )
            .await?;
        }
        "MUP" => {
            let Some(mut bed) = BedRepository::find_by_location(txn, &item.location()).await?
            else {
                return Err(crate::Error::not_found("MUP: the bed in LOC-1.3 not found"));
            };
            if let Some(name) = &item.bed_name {
                bed.name = name.clone();
            }
            bed.updated_at = jiff::Timestamp::now();
            let updated = BedRepository::update(txn, &bed).await?;
            AuditLogRepository::log(
                txn,
                "bed",
                updated.id,
                "mup_via_hl7v2_mfn_m05",
                None,
                Some(patient_administration_system_domain::jsonx::snapshot(
                    &updated,
                )),
                audit,
            )
            .await?;
        }
        "MDL" => {
            let Some(bed) = BedRepository::find_by_location(txn, &item.location()).await? else {
                return Err(crate::Error::not_found("MDL: the bed in LOC-1.3 not found"));
            };
            // An occupied bed closes when its patient leaves (FR-266). The lock orders this against an admission.
            BedRepository::select_for_update(txn, bed.id).await?;
            if BedRepository::has_patient(txn, bed.id).await? {
                BedRepository::set_closure_pending(txn, bed.id, true).await?;
            } else {
                BedRepository::set_status_unchecked(txn, bed.id, BedStatus::OutOfService).await?;
            }
            AuditLogRepository::log(
                txn,
                "bed",
                bed.id,
                "mdl_via_hl7v2_mfn_m05",
                None,
                Some(serde_json::json!({ "bed_code": item.bed_code })),
                audit,
            )
            .await?;
        }
        _ => {
            return Err(crate::Error::validation(
                "unsupported MFN event code in MFE-1",
            ));
        }
    }
    Ok(())
}
