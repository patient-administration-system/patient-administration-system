//! Part of [`super`]: scheduling.

use super::*;
use crate::db::sql::Transact;

#[utoipa::path(
    post,
    path = "/api/hl7/v2/schedule-book",
    tag = "Hl7",
    summary = "Schedule book",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn schedule_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let sch = match r.message.segment("SCH") {
        Some(s) => parse_sch(s),
        None => return ae(&r.inbound, "SCH segment missing"),
    };
    let Some(start) = sch.start else {
        return ae(&r.inbound, "SCH-11 (start datetime) is required");
    };
    let duration = sch.duration_minutes.unwrap_or(30);
    let Ok(end) = crate::time::plus(start, jiff::SignedDuration::from_mins(i64::from(duration)))
    else {
        return ae(&r.inbound, "SCH-11 and SCH-9 end after the last date held");
    };

    let person_id = r.person_id;
    let audit_clone = r.audit.clone();
    let result = state
        .db
        .in_txn::<_, Appointment>(|txn| {
            Box::pin(async move {
                use crate::db::repositories::appointment::AppointmentRepository;
                AppointmentRepository::lock_patient(txn, person_id).await?;
                let overlapping =
                    AppointmentRepository::find_overlapping_for_patient(txn, person_id, start, end)
                        .await?;
                if !overlapping.is_empty() {
                    return Err(crate::Error::conflict(format!(
                        "appointment overlap for person {person_id} at {start}"
                    )));
                }
                let mut appt = Appointment::new(person_id, start, end);
                appt.status = AppointmentStatus::Booked;
                appt.reason = sch.reason.clone();
                let saved = AppointmentRepository::create(txn, &appt).await?;
                crate::interpreter::on_booked(txn, &saved).await?;
                AuditLogRepository::log(
                    txn,
                    "appointment",
                    saved.id,
                    "book_via_hl7v2_s12",
                    None,
                    Some(patient_administration_system_domain::jsonx::snapshot(
                        &saved,
                    )),
                    &audit_clone,
                )
                .await?;
                OutboxRepository::publish(
                    txn,
                    "AppointmentBooked",
                    &serde_json::json!({
                        "appointment_id": saved.id,
                        "person_id": person_id,
                        "source": "hl7v2_s12",
                    }),
                )
                .await?;
                Ok(saved)
            })
        })
        .await;
    match result {
        Ok(a) => aa(
            &r.inbound,
            Some(&format!("filler={} person={person_id}", a.id)),
        ),
        Err(e) => ae(&r.inbound, &e.client_message()),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/schedule-reschedule",
    tag = "Hl7",
    summary = "Schedule reschedule",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn schedule_reschedule(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let sch = match r.message.segment("SCH") {
        Some(s) => parse_sch(s),
        None => return ae(&r.inbound, "SCH segment missing"),
    };
    let Some(filler) = sch.filler_id else {
        return ae(&r.inbound, "SCH-2 (filler appointment id) is required");
    };
    let Some(start) = sch.start else {
        return ae(&r.inbound, "SCH-11 (start datetime) is required");
    };
    let duration = sch.duration_minutes.unwrap_or(30);
    let Ok(end) = crate::time::plus(start, jiff::SignedDuration::from_mins(i64::from(duration)))
    else {
        return ae(&r.inbound, "SCH-11 and SCH-9 end after the last date held");
    };
    use crate::db::repositories::appointment::AppointmentRepository;
    // Lock the appointment, verify ownership/status/overlaps, update, audit, and outbox in one transaction (NFR-25).
    enum S13Fail {
        Reject(String),
        Err(crate::Error),
    }
    let res = async {
        let txn = state.db.begin_txn().await.map_err(S13Fail::Err)?;
        // The PID patient, who must also be the appointment's: taken before the row lock, as everywhere.
        AppointmentRepository::lock_patient(&txn, r.person_id)
            .await
            .map_err(S13Fail::Err)?;
        if let Err(e) = AppointmentRepository::lock_if_current(&txn, filler, None).await {
            return Err(match e {
                crate::Error::NotFound(_) => {
                    S13Fail::Reject("appointment in SCH-2 not found".into())
                }
                other => S13Fail::Err(other),
            });
        }
        let existing = AppointmentRepository::find_by_id(&txn, filler)
            .await
            .map_err(S13Fail::Err)?
            .ok_or_else(|| S13Fail::Reject("appointment in SCH-2 not found".into()))?;
        if existing.person_id != r.person_id {
            return Err(S13Fail::Reject(
                "SCH-2 appointment does not match PID patient".into(),
            ));
        }
        if matches!(
            existing.status,
            AppointmentStatus::Cancelled | AppointmentStatus::NoShow | AppointmentStatus::Fulfilled
        ) {
            return Err(S13Fail::Reject(format!(
                "appointment {filler} is terminal ({:?})",
                existing.status
            )));
        }
        let conflicts = AppointmentRepository::find_overlapping_for_patient_excluding(
            &txn,
            existing.person_id,
            start,
            end,
            filler,
        )
        .await
        .map_err(S13Fail::Err)?;
        if let Some(first) = conflicts.first() {
            return Err(S13Fail::Reject(format!(
                "overlap with appointment {}",
                first.id
            )));
        }
        let mut updated = existing.clone();
        updated.start_datetime = start;
        updated.end_datetime = end;
        updated.updated_at = jiff::Timestamp::now();
        let saved = AppointmentRepository::update(&txn, &updated)
            .await
            .map_err(S13Fail::Err)?;
        AuditLogRepository::log(
            &txn,
            "appointment",
            saved.id,
            "reschedule_via_hl7v2_s13",
            Some(patient_administration_system_domain::jsonx::snapshot(
                &existing,
            )),
            Some(patient_administration_system_domain::jsonx::snapshot(
                &saved,
            )),
            &r.audit,
        )
        .await
        .map_err(S13Fail::Err)?;
        OutboxRepository::publish(
            &txn,
            "AppointmentRescheduled",
            &serde_json::json!({ "appointment_id": saved.id, "source": "hl7v2_s13" }),
        )
        .await
        .map_err(S13Fail::Err)?;
        txn.commit()
            .await
            .map_err(|e| S13Fail::Err(crate::Error::Database(e)))?;
        Ok(())
    }
    .await;
    match res {
        Ok(()) => aa(&r.inbound, Some(&format!("rescheduled filler={filler}"))),
        Err(S13Fail::Reject(msg)) => ae(&r.inbound, &msg),
        Err(S13Fail::Err(e)) => ae(&r.inbound, &client_text(&e)),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/schedule-modify",
    tag = "Hl7",
    summary = "Schedule modify",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn schedule_modify(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let sch = match r.message.segment("SCH") {
        Some(s) => parse_sch(s),
        None => return ae(&r.inbound, "SCH segment missing"),
    };
    let Some(filler) = sch.filler_id else {
        return ae(&r.inbound, "SCH-2 (filler appointment id) is required");
    };
    use crate::db::repositories::appointment::AppointmentRepository;
    let existing = match AppointmentRepository::find_by_id(&state.db, filler).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return ae(&r.inbound, "appointment in SCH-2 not found");
        }
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    if existing.person_id != r.person_id {
        return ae(&r.inbound, "SCH-2 appointment does not match PID patient");
    }
    if matches!(
        existing.status,
        AppointmentStatus::Cancelled | AppointmentStatus::NoShow | AppointmentStatus::Fulfilled
    ) {
        return ae(
            &r.inbound,
            &format!("appointment {filler} is terminal ({:?})", existing.status),
        );
    }
    let mut updated = existing.clone();
    updated.reason = sch.reason.clone();
    updated.updated_at = jiff::Timestamp::now();
    // The change, its audit row and its event commit together, or none of them is kept (NFR-25).
    if let Err(e) = async {
        let txn = state.db.begin_txn().await?;
        let saved = AppointmentRepository::update(&txn, &updated).await?;
        AuditLogRepository::log(
            &txn,
            "appointment",
            saved.id,
            "modify_via_hl7v2_s14",
            Some(patient_administration_system_domain::jsonx::snapshot(
                &existing,
            )),
            Some(patient_administration_system_domain::jsonx::snapshot(
                &saved,
            )),
            &r.audit,
        )
        .await?;
        OutboxRepository::publish(
            &txn,
            "AppointmentModified",
            &serde_json::json!({ "appointment_id": saved.id, "source": "hl7v2_s14" }),
        )
        .await?;
        txn.commit().await.map_err(crate::Error::Database)?;
        Ok::<_, crate::Error>(())
    }
    .await
    {
        return ae(&r.inbound, &client_text(&e));
    }
    aa(&r.inbound, Some(&format!("modified filler={filler}")))
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/schedule-cancel",
    tag = "Hl7",
    summary = "Schedule cancel",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn schedule_cancel(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let sch = match r.message.segment("SCH") {
        Some(s) => parse_sch(s),
        None => return ae(&r.inbound, "SCH segment missing"),
    };
    let Some(filler) = sch.filler_id else {
        return ae(&r.inbound, "SCH-2 (filler appointment id) is required");
    };
    use crate::db::repositories::appointment::AppointmentRepository;
    let existing = match AppointmentRepository::find_by_id(&state.db, filler).await {
        Ok(Some(a)) => a,
        Ok(None) => return ae(&r.inbound, "appointment in SCH-2 not found"),
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    if existing.person_id != r.person_id {
        return ae(&r.inbound, "SCH-2 appointment does not match PID patient");
    }
    // The message does not say who cancelled, so it is not put down to the patient (FR-258).
    match state
        .scheduling
        .cancel(filler, CancellationReason::Other, &r.audit)
        .await
    {
        Ok(_) => aa(&r.inbound, Some(&format!("cancelled filler={filler}"))),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}
