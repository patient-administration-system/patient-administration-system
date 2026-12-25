//! Part of [`super`]: adt.

use super::*;
use crate::adt::When;
use crate::db::sql::Transact;

#[utoipa::path(
    post,
    path = "/api/hl7/v2/patient",
    tag = "Hl7",
    summary = "Add person",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn add_person(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let msg = match parse_message(&body) {
        Ok(m) => m,
        Err(e) => return ar(&Inbound::unknown(), &e.to_string()),
    };
    let h = msh_header(&msg);
    let pid = match msg.segment("PID") {
        Some(s) => s,
        None => return ae(&h.inbound, "PID segment missing"),
    };
    let Some(client) = need_person_client(&state) else {
        return ae(
            &h.inbound,
            "PERSON_SERVICE_URL unset; PAS cannot resolve PID",
        );
    };
    let ctx = upstream_ctx(&request_audit_ctx(&headers));
    match dedup_or_create_person(client, pid, &ctx).await {
        Ok((id, created)) => {
            let diag = if created {
                format!("created person {id}")
            } else {
                format!("matched existing person {id}")
            };
            aa(&h.inbound, Some(&diag))
        }
        Err(e) => ae(&h.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/admit",
    tag = "Hl7",
    summary = "Admit",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn admit(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let msg = match parse_message(&body) {
        Ok(m) => m,
        Err(e) => return ar(&Inbound::unknown(), &e.to_string()),
    };
    let h = msh_header(&msg);
    let pid = match msg.segment("PID") {
        Some(s) => s,
        None => return ae(&h.inbound, "PID segment missing"),
    };
    let pv1 = match msg.segment("PV1") {
        Some(s) => s,
        None => return ae(&h.inbound, "PV1 segment missing"),
    };
    let bed = match bed_from_pv1(&state, &h.inbound, Some(pv1)).await {
        Ok(b) => b,
        Err(answer) => return answer,
    };
    let Some(client) = need_person_client(&state) else {
        return ae(
            &h.inbound,
            "PERSON_SERVICE_URL unset; PAS cannot resolve PID",
        );
    };
    let audit = request_audit_ctx(&headers);
    let ctx = upstream_ctx(&audit);
    let (person_id, _) = match dedup_or_create_person(client, pid, &ctx).await {
        Ok(r) => r,
        Err(e) => return ae(&h.inbound, &client_text(&e)),
    };
    let when = event_time(&msg, Some(44));
    match state
        .adt
        .admit_at(person_id, bed.id, When::told(when.at), &audit)
        .await
    {
        Ok(result) => aa(
            &h.inbound,
            Some(&format!(
                "admitted person={person_id}{} bed={} admission={}",
                when.note(result.admission.admitted_at),
                bed.id,
                result.admission.id
            )),
        ),
        Err(e) => ae(&h.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/transfer",
    tag = "Hl7",
    summary = "Transfer",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn transfer(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let msg = match parse_message(&body) {
        Ok(m) => m,
        Err(e) => return ar(&Inbound::unknown(), &e.to_string()),
    };
    let h = msh_header(&msg);
    let pid = match msg.segment("PID") {
        Some(s) => s,
        None => return ae(&h.inbound, "PID segment missing"),
    };
    let pv1 = match msg.segment("PV1") {
        Some(s) => s,
        None => return ae(&h.inbound, "PV1 segment missing"),
    };
    let bed = match bed_from_pv1(&state, &h.inbound, Some(pv1)).await {
        Ok(b) => b,
        Err(answer) => return answer,
    };
    let Some(client) = need_person_client(&state) else {
        return ae(
            &h.inbound,
            "PERSON_SERVICE_URL unset; PAS cannot resolve PID",
        );
    };
    let audit = request_audit_ctx(&headers);
    let ctx = upstream_ctx(&audit);
    let (person_id, _) = match dedup_or_create_person(client, pid, &ctx).await {
        Ok(r) => r,
        Err(e) => return ae(&h.inbound, &client_text(&e)),
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(
                &h.inbound,
                &format!("no open admission for person {person_id}"),
            );
        }
        Err(e) => return ae(&h.inbound, &client_text(&e)),
    };
    // PV1-44 of a transfer is when the stay began.
    let when = event_time(&msg, None);
    match state
        .adt
        .transfer_at(admission.id, bed.id, When::told(when.at), &audit)
        .await
    {
        Ok(t) => aa(
            &h.inbound,
            Some(&format!(
                "transferred person={person_id}{} admission={} to bed={}",
                when.note(t.transferred_at),
                admission.id,
                bed.id
            )),
        ),
        Err(e) => ae(&h.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/discharge",
    tag = "Hl7",
    summary = "Discharge",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn discharge(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let msg = match parse_message(&body) {
        Ok(m) => m,
        Err(e) => return ar(&Inbound::unknown(), &e.to_string()),
    };
    let h = msh_header(&msg);
    let pid = match msg.segment("PID") {
        Some(s) => s,
        None => return ae(&h.inbound, "PID segment missing"),
    };
    let Some(client) = need_person_client(&state) else {
        return ae(
            &h.inbound,
            "PERSON_SERVICE_URL unset; PAS cannot resolve PID",
        );
    };
    let audit = request_audit_ctx(&headers);
    let ctx = upstream_ctx(&audit);
    let (person_id, _) = match dedup_or_create_person(client, pid, &ctx).await {
        Ok(r) => r,
        Err(e) => return ae(&h.inbound, &client_text(&e)),
    };
    let admission = match AdmissionRepository::find_open_for_patient(&state.db, person_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(
                &h.inbound,
                &format!("no open admission for person {person_id}"),
            );
        }
        Err(e) => return ae(&h.inbound, &client_text(&e)),
    };
    let when = event_time(&msg, Some(45));
    match state
        .adt
        .discharge_at(admission.id, When::told(when.at), &audit)
        .await
    {
        Ok(d) => aa(
            &h.inbound,
            Some(&format!(
                "discharged person={person_id}{} admission={}",
                when.note(d.discharged_at),
                admission.id
            )),
        ),
        Err(e) => ae(&h.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/register",
    tag = "Hl7",
    summary = "Register",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    // PV1-2 chooses Emergency vs Outpatient. Missing PV1 → Outpatient.
    let class_str = match r.message.segment("PV1") {
        Some(pv1) => pv1_class_or_outpatient(pv1),
        None => "Outpatient",
    };
    let class = if class_str == "Emergency" {
        EncounterClass::Emergency
    } else {
        EncounterClass::Outpatient
    };
    // Build an Encounter directly in `Arrived` status (no bed allocated).
    let mut enc = Encounter::new(r.person_id, class);
    enc.status = EncounterStatus::Arrived;
    let when = event_time(&r.message, Some(44));
    if let Some(at) = when.at.filter(|at| *at <= enc.period_start) {
        enc.period_start = at;
    }
    let enc_clone = enc.clone();
    let audit_clone = r.audit.clone();
    let res = state
        .db
        .in_txn::<_, Encounter>(|txn| {
            Box::pin(async move {
                let e = EncounterRepository::create(txn, &enc_clone).await?;
                AuditLogRepository::log(
                    txn,
                    "encounter",
                    e.id,
                    "register_via_hl7v2_a04",
                    None,
                    Some(patient_administration_system_domain::jsonx::snapshot(&e)),
                    &audit_clone,
                )
                .await?;
                OutboxRepository::publish(
                    txn,
                    "EncounterRegistered",
                    &serde_json::json!({
                        "encounter_id": e.id,
                        "person_id": e.person_id,
                        "class": format!("{:?}", e.class),
                        "source": "hl7v2_a04",
                    }),
                )
                .await?;
                Ok(e)
            })
        })
        .await;
    match res {
        Ok(e) => aa(
            &r.inbound,
            Some(&format!(
                "registered encounter={}{} person={} class={}",
                e.id,
                when.note(e.period_start),
                r.person_id,
                class_str
            )),
        ),
        Err(e) => ae(&r.inbound, &e.client_message()),
    }
}
