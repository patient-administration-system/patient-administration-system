//! Part of [`super`]: adt changes.

use super::*;

#[utoipa::path(
    post,
    path = "/api/hl7/v2/pre-admit",
    tag = "Hl7",
    summary = "Pre admit",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn pre_admit(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let bed_code = match r.message.segment("PV1").and_then(extract_bed_code_from_pv1) {
        Some(c) => c,
        None => return ae(&r.inbound, "PV1-3.3 (bed) is required"),
    };
    let bed = match BedRepository::find_by_code(&state.db, &bed_code).await {
        Ok(Some(b)) => b,
        Ok(None) => {
            return ae(&r.inbound, "bed in PV1-3.3 not found");
        }
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    match state
        .adt
        .pre_admit(r.person_id, bed.id, Some("hl7v2_a05"), &r.audit)
        .await
    {
        Ok(e) => aa(
            &r.inbound,
            Some(&format!(
                "pre-admitted person={} encounter={} bed={}",
                r.person_id, e.id, bed.id
            )),
        ),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/cancel-pre-admit",
    tag = "Hl7",
    summary = "Cancel pre admit",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn cancel_pre_admit(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let bed_code = match r.message.segment("PV1").and_then(extract_bed_code_from_pv1) {
        Some(c) => c,
        None => return ae(&r.inbound, "PV1-3.3 (bed) is required"),
    };
    let bed = match BedRepository::find_by_code(&state.db, &bed_code).await {
        Ok(Some(b)) => b,
        Ok(None) => {
            return ae(&r.inbound, "bed in PV1-3.3 not found");
        }
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    match state
        .adt
        .cancel_pre_admit(r.person_id, bed.id, Some("hl7v2_a38"), &r.audit)
        .await
    {
        Ok(e) => aa(
            &r.inbound,
            Some(&format!(
                "cancelled pre-admit person={} encounter={} bed={}",
                r.person_id, e.id, bed.id
            )),
        ),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/change-to-inpatient",
    tag = "Hl7",
    summary = "Change to inpatient",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn change_to_inpatient(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let bed_code = match r.message.segment("PV1").and_then(extract_bed_code_from_pv1) {
        Some(c) => c,
        None => return ae(&r.inbound, "PV1-3.3 (bed) is required"),
    };
    let bed = match BedRepository::find_by_code(&state.db, &bed_code).await {
        Ok(Some(b)) => b,
        Ok(None) => {
            return ae(&r.inbound, "bed in PV1-3.3 not found");
        }
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    match state
        .adt
        .change_to_inpatient(r.person_id, bed.id, Some("hl7v2_a06"), &r.audit)
        .await
    {
        Ok(result) => aa(
            &r.inbound,
            Some(&format!(
                "promoted person={} encounter={} bed={}",
                r.person_id, result.encounter.id, bed.id
            )),
        ),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/change-to-outpatient",
    tag = "Hl7",
    summary = "Change to outpatient",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn change_to_outpatient(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(
                &r.inbound,
                &format!("no open admission for person {}", r.person_id),
            );
        }
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    match state
        .adt
        .change_to_outpatient(admission.id, Some("hl7v2_a07"), &r.audit)
        .await
    {
        Ok(e) => aa(
            &r.inbound,
            Some(&format!(
                "demoted person={} encounter={}",
                r.person_id, e.id
            )),
        ),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/update",
    tag = "Hl7",
    summary = "Update",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    change_person(&state, &headers, &body).await
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/update-person",
    tag = "Hl7",
    summary = "Update person",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn update_person(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    change_person(&state, &headers, &body).await
}

/// A08 and A31: lay what the PID gives over the person's current record (FR-260). person-service replaces the record
/// with what it is sent, so it is read first; what the message does not say is kept.
async fn change_person(state: &AppState, headers: &HeaderMap, body: &str) -> Hl7Response {
    let r = match resolve_person_or_ack(state, headers, body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let changed = async {
        let held = r.client.get(r.person_id, &r.upstream).await?;
        let changed = person_update::over(held.data, &r.pid);
        r.client.update(r.person_id, changed, &r.upstream).await
    }
    .await;
    match changed {
        Ok(_) => aa(&r.inbound, Some(&format!("updated person={}", r.person_id))),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/cancel-admit",
    tag = "Hl7",
    summary = "Cancel admit",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn cancel_admit(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(
                &r.inbound,
                &format!("no open admission for person {}", r.person_id),
            );
        }
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    match state
        .adt
        .cancel_admission(admission.id, Some("hl7v2_a11"), &r.audit)
        .await
    {
        Ok(_) => aa(
            &r.inbound,
            Some(&format!(
                "cancelled admission={} person={}",
                admission.id, r.person_id
            )),
        ),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/cancel-transfer",
    tag = "Hl7",
    summary = "Cancel transfer",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn cancel_transfer(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(
                &r.inbound,
                &format!("no open admission for person {}", r.person_id),
            );
        }
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    match state
        .adt
        .cancel_transfer(admission.id, Some("hl7v2_a12"), &r.audit)
        .await
    {
        Ok(_) => aa(
            &r.inbound,
            Some(&format!("reverted transfer on admission={}", admission.id)),
        ),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/cancel-discharge",
    tag = "Hl7",
    summary = "Cancel discharge",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn cancel_discharge(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let (admission, _discharge) =
        match AdmissionRepository::find_most_recently_discharged_for_patient(&state.db, r.person_id)
            .await
        {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                return ae(
                    &r.inbound,
                    &format!("no discharged admission found for person {}", r.person_id),
                );
            }
            Err(e) => return ae(&r.inbound, &client_text(&e)),
        };
    let admission_id = admission.id;
    match state.adt.cancel_discharge(admission_id, &r.audit).await {
        Ok(_) => aa(
            &r.inbound,
            Some(&format!(
                "reinstated discharge on admission={admission_id} person={}",
                r.person_id
            )),
        ),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/leave-start",
    tag = "Hl7",
    summary = "Leave start",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn leave_start(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(
                &r.inbound,
                &format!("no open admission for person {}", r.person_id),
            );
        }
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    match state
        .adt
        .start_leave(admission.id, Some("hl7v2_a21"), &r.audit)
        .await
    {
        Ok(e) => aa(
            &r.inbound,
            Some(&format!(
                "leave-start admission={} encounter={}",
                admission.id, e.id
            )),
        ),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/leave-end",
    tag = "Hl7",
    summary = "Leave end",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn leave_end(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(
                &r.inbound,
                &format!("no open admission for person {}", r.person_id),
            );
        }
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    match state
        .adt
        .end_leave(admission.id, Some("hl7v2_a22"), &r.audit)
        .await
    {
        Ok(e) => aa(
            &r.inbound,
            Some(&format!(
                "leave-end admission={} encounter={}",
                admission.id, e.id
            )),
        ),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/delete-patient",
    tag = "Hl7",
    summary = "Delete patient",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn delete_patient(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let client = r.client.as_ref();
    match client.delete(r.person_id, &r.upstream).await {
        Ok(()) => aa(&r.inbound, Some(&format!("deleted person={}", r.person_id))),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/merge",
    tag = "Hl7",
    summary = "Merge",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn merge(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    // A40 carries the SURVIVOR in PID and the SOURCE MRN in MRG-1. The
    // upstream merge endpoint takes two ids — we resolve PID via
    // dedup-or-create and MRG via a search on the source MRN.
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let mrg = match r.message.segment("MRG") {
        Some(s) => s,
        None => return ae(&r.inbound, "MRG segment missing"),
    };
    let Some(source) = MessageId::read(&mrg.raw(1)) else {
        return ae(&r.inbound, "MRG-1.1 (source MRN) is required");
    };
    let client = r.client.as_ref();
    // The source must already exist: there is nobody to merge from otherwise. It is found as the survivor is, by
    // number, issuer and the date of birth in the PID: a merge cannot be undone (FR-257).
    let born = birth_date_of(&r.pid);
    let source_id = match find_person(client, &source, born.as_deref(), &r.upstream).await {
        Ok(Some(id)) => id,
        Ok(None) => return ae(&r.inbound, "patient in MRG-1 not found"),
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    if source_id == r.person_id {
        return ae(
            &r.inbound,
            "MRG-1 resolved to the same person as PID (self-merge)",
        );
    }
    match client.merge(source_id, r.person_id, &r.upstream).await {
        Ok(_) => {
            let event_id = uuid::Uuid::new_v5(
                &uuid::Uuid::NAMESPACE_OID,
                format!("hl7-a40|{source_id}|{}", r.person_id).as_bytes(),
            );
            let outcome = crate::upstream::MergeOutcome {
                source_id,
                target_id: r.person_id,
            };
            if let Err(e) = crate::api::rest::upstream_proxy::apply_person_merge(
                &state.db, event_id, "hl7_a40", &outcome, &r.audit,
            )
            .await
            {
                return ae(&r.inbound, &format!("local merge propagation failed: {e}"));
            }
            aa(
                &r.inbound,
                Some(&format!(
                    "merged source={source_id} into target={}",
                    r.person_id
                )),
            )
        }
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}
