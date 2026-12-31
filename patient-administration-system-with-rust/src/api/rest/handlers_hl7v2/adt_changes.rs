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
    let bed = match bed_from_pv1(&state, &r.inbound, r.message.segment("PV1")).await {
        Ok(b) => b,
        Err(answer) => return answer,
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
    let r = match known_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let bed = match bed_from_pv1(&state, &r.inbound, r.message.segment("PV1")).await {
        Ok(b) => b,
        Err(answer) => return answer,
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
    let r = match known_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let bed = match bed_from_pv1(&state, &r.inbound, r.message.segment("PV1")).await {
        Ok(b) => b,
        Err(answer) => return answer,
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
    let r = match known_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(&r.inbound, "no open admission for person in PID");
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
    let r = match known_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(&r.inbound, "no open admission for person in PID");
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
    let r = match known_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(&r.inbound, "no open admission for person in PID");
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
    let r = match known_person_or_ack(&state, &headers, &body).await {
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
                    "no discharged admission found for person in PID",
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
    let r = match known_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(&r.inbound, "no open admission for person in PID");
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
    let r = match known_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, r.person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(&r.inbound, "no open admission for person in PID");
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
    // HL7 v2 deletes a visit with A23 and a person with A29. Senders do not agree on which they mean, and a person
    // deleted by mistake cannot be put back, so this deletes neither and says what to do (FR-290).
    let r = match person_request(&state, &headers, &body) {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    ae(
        &r.inbound,
        "A23 deletes nothing here: cancel a stay with A11, delete a patient record with DELETE /api/patients",
    )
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
    // Validate the source before any write to person-service (FR-257).
    let r = match person_request(&state, &headers, &body) {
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
        Ok(Some(id)) => Some(id),
        Ok(None) => None,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    let Some(source_id) = source_id else {
        // A replay after the upstream merge needs two existing UUIDs.
        let target_id = match existing_person(client, &r.pid, &r.upstream).await {
            Ok(Some(id)) => id,
            Ok(None) => return ae(&r.inbound, "patient in MRG-1 not found"),
            Err(e) => return ae(&r.inbound, &client_text(&e)),
        };
        return match unfinished_merge::find(&state.db, client, &source, target_id, &r.upstream)
            .await
        {
            Ok(Some(source_id)) => move_our_rows(&state, &r, source_id, target_id).await,
            Ok(None) => ae(&r.inbound, "patient in MRG-1 not found"),
            Err(e) => ae(&r.inbound, &client_text(&e)),
        };
    };
    let target_id = match dedup_or_create_person(client, &r.pid, &r.upstream).await {
        Ok((id, _)) => id,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    if source_id == target_id {
        return ae(
            &r.inbound,
            "MRG-1 resolved to the same person as PID (self-merge)",
        );
    }
    if let Err(e) = unfinished_merge::begin(&state.db, &source, source_id, target_id).await {
        return ae(&r.inbound, &client_text(&e));
    }
    match client.merge(source_id, target_id, &r.upstream).await {
        Ok(_) => move_our_rows(&state, &r, source_id, target_id).await,
        Err(e) => {
            // A plain refusal leaves nothing to finish. After any other fault the merge may have been made.
            if matches!(
                e,
                crate::Error::Validation(_)
                    | crate::Error::Conflict(_)
                    | crate::Error::Forbidden(_)
            ) && let Err(e) = unfinished_merge::forget(&state.db, source_id).await
            {
                tracing::warn!(error = %e, "a refused merge is still written down as under way");
            }
            ae(&r.inbound, &client_text(&e))
        }
    }
}

/// Person-service has merged `source_id` into the message's patient: move our own rows, and answer.
async fn move_our_rows(
    state: &AppState,
    r: &PersonRequest,
    source_id: uuid::Uuid,
    target_id: uuid::Uuid,
) -> Hl7Response {
    let event_id = uuid::Uuid::new_v5(
        &uuid::Uuid::NAMESPACE_OID,
        format!("hl7-a40|{source_id}|{target_id}").as_bytes(),
    );
    let outcome = crate::upstream::MergeOutcome {
        source_id,
        target_id,
    };
    match crate::api::rest::upstream_proxy::apply_person_merge(
        &state.db,
        event_id,
        crate::api::rest::upstream_proxy::HL7_A40,
        &outcome,
        &r.audit,
    )
    .await
    {
        Ok(_) => aa(
            &r.inbound,
            Some(&format!(
                "merged source={source_id} into target={target_id}"
            )),
        ),
        Err(e) => ae(
            &r.inbound,
            &format!(
                "local merge propagation failed, send the message again: {}",
                client_text(&e)
            ),
        ),
    }
}
