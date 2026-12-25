//! Part of [`super`]: scheduling.

use super::*;
use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::placer_id::{MAX_ISSUER, MAX_VALUE, PlacerId, PlacerIdRepository};
use crate::db::sql::Transact;
use crate::hl7v2::pid_translation::{scheduled_service, where_and_whom};

/// The AE for a message with no usable start (FR-264).
const NO_START: &str =
    "SCH-11 (start datetime) is required, as a time that exists on the day the clocks change";

/// Added to the acknowledgement of a visit that was kept though the patient has another at the same time (WPAS-27).
/// MSA-3 is cut at 80 characters, so it follows our id and nothing longer.
const OVERLAPS: &str = " overlap=kept";

/// The sender's own id for the appointment (SCH-1), with its issuer: the OID or the name in the field, or the
/// sending application and facility when it names neither (FR-259). A word such as `N/A` in place of an id is none.
fn placer_of(r: &ResolvedHeader) -> Result<Option<PlacerId>, crate::Error> {
    let Some(sch) = r.message.segment("SCH") else {
        return Ok(None);
    };
    let part = |n| sch.component_text(1, n).trim().to_string();
    let value = part(1);
    if crate::identifiers::names_nothing(&value) {
        return Ok(None);
    }
    let (name, oid) = (part(2), part(3));
    let issuer = if !oid.is_empty() {
        format!("urn:oid:{oid}")
    } else if !name.is_empty() {
        name
    } else {
        format!("{}|{}", r.inbound.sending_app, r.inbound.sending_facility)
    };
    if value.chars().count() > MAX_VALUE || issuer.chars().count() > MAX_ISSUER {
        return Err(crate::Error::validation("SCH-1 is too long"));
    }
    Ok(Some(PlacerId { issuer, value }))
}

/// The appointment a message is about: by the sender's id (SCH-1) when it booked it here, else by ours (SCH-2).
async fn appointment_of(
    db: &crate::db::sql::Pool,
    r: &ResolvedHeader,
    filler: Option<uuid::Uuid>,
) -> Result<uuid::Uuid, crate::Error> {
    let placer = placer_of(r)?;
    let named = match &placer {
        Some(p) => PlacerIdRepository::find(db, p).await?,
        None => None,
    };
    match (named, filler) {
        (Some(theirs), Some(ours)) if theirs != ours => {
            // SCH-2 may be a third system's id. Only an appointment of ours contradicts SCH-1.
            if AppointmentRepository::find_by_id(db, ours).await?.is_some() {
                return Err(crate::Error::conflict(
                    "SCH-1 and SCH-2 name different appointments",
                ));
            }
            Ok(theirs)
        }
        (Some(id), _) | (None, Some(id)) => Ok(id),
        (None, None) if placer.is_some() => {
            Err(crate::Error::validation("appointment in SCH-1 not found"))
        }
        (None, None) => Err(crate::Error::validation("SCH-1 or SCH-2 is required")),
    }
}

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
        return ae(&r.inbound, NO_START);
    };
    let duration = sch.duration_minutes.unwrap_or(30);
    let Ok(end) = crate::time::plus(start, jiff::SignedDuration::from_mins(i64::from(duration)))
    else {
        return ae(&r.inbound, "SCH-11 and SCH-9 end after the last date held");
    };

    let placer = match placer_of(&r) {
        Ok(p) => p,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    let person_id = r.person_id;
    let audit_clone = r.audit.clone();
    let service = scheduled_service(&r.message);
    let resources = match where_and_whom(&r.message) {
        Ok(w) => w,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    let result = state
        .db
        .in_txn::<_, (Appointment, bool)>(|txn| {
            Box::pin(async move {
                AppointmentRepository::lock_patient(txn, person_id).await?;
                let overlapping =
                    AppointmentRepository::find_overlapping_for_patient(txn, person_id, start, end)
                        .await?;
                // The sender runs this visit under an id of its own, so refusing it would only hide it from staff here.
                // It is kept, and the work queue asks a person to settle the two (WPAS-27). With no id nothing
                // later could move or cancel it, so it is refused.
                if !overlapping.is_empty() && placer.is_none() {
                    return Err(crate::Error::conflict(format!(
                        "appointment overlap for person {person_id} at {start}"
                    )));
                }
                let mut appt = Appointment::new(person_id, start, end);
                appt.status = AppointmentStatus::Booked;
                appt.reason = sch.reason.clone();
                resources.onto(&mut appt);
                let saved = AppointmentRepository::create(txn, &appt).await?;
                if let Some(p) = &placer {
                    PlacerIdRepository::keep(txn, p, saved.id).await?;
                }
                crate::follow_up::set_service(txn, saved.id, service.as_deref()).await?;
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
                Ok((saved, !overlapping.is_empty()))
            })
        })
        .await;
    match result {
        Ok((a, overlaps)) => aa(
            &r.inbound,
            Some(&format!(
                "filler={}{} person={person_id}",
                a.id,
                if overlaps { OVERLAPS } else { "" }
            )),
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
    let filler = match appointment_of(&state.db, &r, sch.filler_id).await {
        Ok(id) => id,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    let Some(start) = sch.start else {
        return ae(&r.inbound, NO_START);
    };
    let resources = match where_and_whom(&r.message) {
        Ok(w) => w,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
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
        let outside = PlacerIdRepository::is_from_outside(&txn, filler)
            .await
            .map_err(S13Fail::Err)?;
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
        // With no length in the message, it keeps the one it has.
        let length = sch.duration_minutes.map_or_else(
            || {
                existing
                    .end_datetime
                    .duration_since(existing.start_datetime)
            },
            |m| jiff::SignedDuration::from_mins(i64::from(m)),
        );
        let end = crate::time::plus(start, length)
            .map_err(|_| S13Fail::Reject("SCH-11 and SCH-9 end after the last date held".into()))?;
        let conflicts = AppointmentRepository::find_overlapping_for_patient_excluding(
            &txn,
            existing.person_id,
            start,
            end,
            filler,
        )
        .await
        .map_err(S13Fail::Err)?;
        // A visit its own system moved is kept where that system says it is, as a new one is (WPAS-27).
        if let (Some(first), false) = (conflicts.first(), outside) {
            return Err(S13Fail::Reject(format!(
                "overlap with appointment {}",
                first.id
            )));
        }
        let mut told = existing.clone();
        resources.onto(&mut told);
        let saved =
            crate::scheduling::SchedulingService::move_tx(&txn, &told, start, end, &r.audit)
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
            &serde_json::json!({
                "appointment_id": saved.id,
                "person_id": saved.person_id,
                "start": saved.start_datetime,
                "source": "hl7v2_s13",
            }),
        )
        .await
        .map_err(S13Fail::Err)?;
        txn.commit()
            .await
            .map_err(|e| S13Fail::Err(crate::Error::Database(e)))?;
        Ok(!conflicts.is_empty())
    }
    .await;
    match res {
        Ok(overlaps) => {
            state.scheduling.cancel_ride(filler).await;
            let note = if overlaps { OVERLAPS } else { "" };
            aa(
                &r.inbound,
                Some(&format!("rescheduled filler={filler}{note}")),
            )
        }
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
    let filler = match appointment_of(&state.db, &r, sch.filler_id).await {
        Ok(id) => id,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    let resources = match where_and_whom(&r.message) {
        Ok(w) => w,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    // The appointment is read under its lock, so a cancellation that is being saved is waited for and then seen (NFR-27).
    // The change, its audit row and its event commit together, or none of them is kept (NFR-25).
    let refused = async {
        let txn = state.db.begin_txn().await?;
        let existing = match AppointmentRepository::lock_if_current(&txn, filler, None).await {
            Ok(a) => a,
            Err(crate::Error::NotFound(_)) => {
                return Ok(Some("appointment in SCH-2 not found".to_string()));
            }
            Err(e) => return Err(e),
        };
        if existing.person_id != r.person_id {
            return Ok(Some(
                "SCH-2 appointment does not match PID patient".to_string(),
            ));
        }
        if matches!(
            existing.status,
            AppointmentStatus::Cancelled | AppointmentStatus::NoShow | AppointmentStatus::Fulfilled
        ) {
            return Ok(Some(format!(
                "appointment {filler} is terminal ({:?})",
                existing.status
            )));
        }
        let mut updated = existing.clone();
        // An empty SCH-7 says nothing about the reason; it does not remove it.
        if let Some(reason) = sch.reason.clone() {
            updated.reason = Some(reason);
        }
        resources.onto(&mut updated);
        updated.updated_at = jiff::Timestamp::now();
        let saved = AppointmentRepository::update(&txn, &updated).await?;
        crate::follow_up::set_service(&txn, saved.id, scheduled_service(&r.message).as_deref())
            .await?;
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
        Ok::<_, crate::Error>(None)
    }
    .await;
    match refused {
        Ok(None) => {}
        Ok(Some(why)) => return ae(&r.inbound, &why),
        Err(e) => return ae(&r.inbound, &client_text(&e)),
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
    end_booking(&state, &headers, &body, Ending::Cancelled).await
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/schedule-delete",
    tag = "Hl7",
    summary = "Schedule delete",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn schedule_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    end_booking(&state, &headers, &body, Ending::Deleted).await
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/schedule-no-show",
    tag = "Hl7",
    summary = "Schedule no show",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn schedule_no_show(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    end_booking(&state, &headers, &body, Ending::Missed).await
}

/// How a message says an appointment ended.
#[derive(Clone, Copy)]
enum Ending {
    /// S15.
    Cancelled,
    /// S17: its owner deleted it. The record and its history stay here, as a cancelled appointment.
    Deleted,
    /// S26.
    Missed,
}

async fn end_booking(
    state: &AppState,
    headers: &HeaderMap,
    body: &str,
    ending: Ending,
) -> Hl7Response {
    let r = match resolve_person_or_ack(state, headers, body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let sch = match r.message.segment("SCH") {
        Some(s) => parse_sch(s),
        None => return ae(&r.inbound, "SCH segment missing"),
    };
    let filler = match appointment_of(&state.db, &r, sch.filler_id).await {
        Ok(id) => id,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    let existing = match AppointmentRepository::find_by_id(&state.db, filler).await {
        Ok(Some(a)) => a,
        Ok(None) => return ae(&r.inbound, "appointment in SCH-2 not found"),
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    if existing.person_id != r.person_id {
        return ae(&r.inbound, "SCH-2 appointment does not match PID patient");
    }
    let (done, word) = match ending {
        // The message does not say who cancelled, so it is not put down to the patient (FR-258).
        Ending::Cancelled | Ending::Deleted => (
            state
                .scheduling
                .cancel(filler, CancellationReason::Other, &r.audit)
                .await,
            if matches!(ending, Ending::Deleted) {
                "deleted"
            } else {
                "cancelled"
            },
        ),
        Ending::Missed => (
            state.scheduling.mark_no_show(filler, &r.audit).await,
            "missed",
        ),
    };
    match done {
        Ok(_) => aa(&r.inbound, Some(&format!("{word} filler={filler}"))),
        Err(e) => ae(&r.inbound, &client_text(&e)),
    }
}
