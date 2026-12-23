//! REST handlers for the scheduling surface: slot booking and the appointment lifecycle on top of
//! [`crate::scheduling::SchedulingService`]. Appointment series are in `handlers_series`.

use crate::api::rest::extract::OptionalJson;
use axa::extract::{Json, Path, Query};
use axum::{extract::State, http::HeaderMap};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::api::rest::handlers::{audit_ctx, ok_json};
use crate::api::rest::upstream_proxy::user_context_from_headers;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[schema(as = handlers_scheduling::BookBody)]
pub struct BookBody {
    pub person_id: Uuid,
}

#[derive(Debug, Deserialize, Default, utoipa::ToSchema)]
pub struct CancelBody {
    /// Free text from older callers. Accepted and ignored; use `barrier_code`.
    #[serde(default)]
    pub reason: Option<String>,
    /// Who is cancelling. Defaults to `patient`, which is what this endpoint always recorded.
    #[serde(default)]
    pub cancelled_by: Option<crate::models::appointment::CancelledBy>,
    /// The patient's barrier, when they gave one. An unknown code is refused with 422.
    #[serde(default)]
    pub barrier_code: Option<crate::models::appointment::BarrierCode>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BarrierBody {
    pub barrier_code: crate::models::appointment::BarrierCode,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RangeQuery {
    /// Start of the window of appointment starts. Required, with `to`, unless `updated_since` is given.
    pub from: Option<jiff::Timestamp>,
    pub to: Option<jiff::Timestamp>,
}

/// `GET /api/appointments?from=<rfc3339>&to=<rfc3339>` — appointments
/// starting in `[from, to)`. The range is capped at 366 days. With `updated_since` (and `updated_before`),
/// the appointments changed in that window instead, oldest change first, deleted ones included (their
/// `deleted_at` is set), within `[from, to)` when given, for an integrator that polls (TSC-6).
#[utoipa::path(
    get,
    path = "/api/appointments",
    tag = "Appointments",
    params(RangeQuery, crate::paging::ChangedQuery, crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::appointment::Appointment>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_appointments(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    Query(q): Query<RangeQuery>,
    Query(changed): Query<crate::paging::ChangedQuery>,
) -> HandlerResult {
    use crate::db::repositories::appointment::AppointmentRepository;
    let window = match changed.window() {
        Ok(w) => w,
        Err(e) => return error_to_response(e),
    };
    match (q.from, q.to) {
        (Some(from), Some(to))
            if to <= from || to.duration_since(from) > crate::time::days(366) =>
        {
            return error_to_response(crate::Error::validation(
                "`from` must precede `to` by at most 366 days",
            ));
        }
        (Some(_), None) | (None, Some(_)) => {
            return error_to_response(crate::Error::validation("`from` and `to` go together"));
        }
        (None, None) if window.is_none() => {
            return error_to_response(crate::Error::validation(
                "`from` and `to` are required, or `updated_since` for the appointments that changed",
            ));
        }
        _ => {}
    }
    let page = match crate::paging::Page::new(&uri, 500) {
        Ok(page) => page,
        Err(e) => return error_to_response(e),
    };
    let rows = match (window, q.from, q.to) {
        (Some(window), from, to) => {
            AppointmentRepository::list_changed(&state.db, window, from, to, page.rows()).await
        }
        (None, Some(from), Some(to)) => {
            AppointmentRepository::list_between(&state.db, from, to, page.rows()).await
        }
        // Refused above.
        (None, _, _) => Ok(Vec::new()),
    };
    match rows {
        Ok(rows) if window.is_some() => {
            crate::api::rest::handlers::ok_changed_page(&uri, &page, rows, |a| (a.updated_at, a.id))
        }
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PatientAppointmentsQuery {
    /// `upcoming` (not yet started, soonest first), `past` (most recent first), or omit for all, earliest first.
    pub when: Option<String>,
}

/// `GET /api/patients/{id}/appointments`: one page of a patient's appointments (default 100), with
/// `meta.next` for the rest (NFR-23, audit PA-14). `when=upcoming` lists the visits still to come, so a
/// long history cannot push them off the first page.
#[utoipa::path(
    get,
    path = "/api/patients/{id}/appointments",
    tag = "Patients",
    params(("id" = String, Path, description = "Path parameter `id`"), PatientAppointmentsQuery, crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::appointment::Appointment>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_patient_appointments(
    State(state): State<AppState>,
    Path(person_id): Path<Uuid>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    axum::extract::Query(q): axum::extract::Query<PatientAppointmentsQuery>,
) -> HandlerResult {
    use crate::db::repositories::appointment::{AppointmentRepository, PatientWindow};
    let when = match PatientWindow::parse(q.when.as_deref()) {
        Ok(w) => w,
        Err(e) => return error_to_response(e),
    };
    let page = match crate::paging::Page::new(&uri, 100) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match AppointmentRepository::list_for_patient(
        &state.db,
        person_id,
        when,
        state.clock.now(),
        page.rows(),
    )
    .await
    {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/slots/:id/book` — book the named slot for the supplied
/// person id. Body: `{ "person_id": "<uuid>" }`.
#[utoipa::path(
    post,
    path = "/api/slots/{id}/book",
    tag = "Slots",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = BookBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::appointment::Appointment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn book_slot(
    State(state): State<AppState>,
    Path(slot_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<BookBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    match state
        .scheduling
        .book_slot(slot_id, body.person_id, &ctx)
        .await
    {
        Ok(appt) => ok_json(appt),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/appointments/:id` — one appointment. The response carries `ETag`, the version to send back in
/// `If-Match` on a cancel or a rebook (OFH-1).
#[utoipa::path(
    get,
    path = "/api/appointments/{id}",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope. The `ETag` header is the appointment's version", body = crate::api::ApiResponse<crate::models::appointment::Appointment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_appointment(
    State(state): State<AppState>,
    Path(appointment_id): Path<Uuid>,
) -> HandlerResult {
    match crate::db::repositories::appointment::AppointmentRepository::find_by_id(
        &state.db,
        appointment_id,
    )
    .await
    {
        Ok(Some(a)) => ok_json(a),
        Ok(None) => error_to_response(crate::error::Error::not_found(format!(
            "appointment {appointment_id}"
        ))),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/slots/:id` — one slot. The response carries `ETag`, the version to send back in `If-Match` on a
/// change of capacity or ring-fence (OFH-11).
#[utoipa::path(
    get,
    path = "/api/slots/{id}",
    tag = "Scheduling",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope. The `ETag` header is the slot's version", body = crate::api::ApiResponse<crate::models::schedule::Slot>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_slot(State(state): State<AppState>, Path(slot_id): Path<Uuid>) -> HandlerResult {
    match crate::db::repositories::slot::SlotRepository::find_by_id(&state.db, slot_id).await {
        Ok(Some(s)) => ok_json(s),
        Ok(None) => error_to_response(crate::error::Error::not_found(format!("slot {slot_id}"))),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/appointments/:id/cancel` — cancel a booked appointment.
/// Body: `{ "reason": "<free text>" }` (optional; defaults to
/// `PatientRequest`).
#[utoipa::path(
    post,
    path = "/api/appointments/{id}/cancel",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = CancelBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::appointment::Appointment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn cancel_appointment(
    State(state): State<AppState>,
    Path(appointment_id): Path<Uuid>,
    headers: HeaderMap,
    OptionalJson(body): OptionalJson<CancelBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    // RCA-DECL-1: an absent body is the empty request (every field is optional).
    let body = body.unwrap_or(Default::default());
    let details = crate::scheduling::CancelDetails {
        cancelled_by: body
            .cancelled_by
            .unwrap_or(crate::models::appointment::CancelledBy::Patient),
        barrier_code: body.barrier_code,
        legacy_reason: None,
    };
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "appointment") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match state
        .scheduling
        .cancel_if_unchanged(appointment_id, details, expected, &ctx)
        .await
    {
        Ok(appt) => ok_json(appt),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RoomBody {
    /// Where the patient is now; empty or absent clears it.
    #[serde(default)]
    pub room: Option<String>,
}

/// `PUT /api/appointments/{id}/location` — move a patient who has arrived to a room (CORE-4). Audited.
/// Needs `If-Match` with the appointment's version, the `ETag` of `GET /api/appointments/{id}`: none is `428`, a stale one `412` (OFH-10).
#[utoipa::path(
    put,
    path = "/api/appointments/{id}/location",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = RoomBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::appointment::Appointment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn move_to_room(
    State(state): State<AppState>,
    Path(appointment_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<RoomBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "appointment") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match state
        .scheduling
        .move_to_room_if_unchanged(appointment_id, body.room.as_deref(), expected, &ctx)
        .await
    {
        Ok(a) => ok_json(a),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/facility/in-facility` — everyone who has arrived and not been completed, longest waiting first,
/// with the minutes they have been here and where they are (CORE-4).
#[utoipa::path(
    get,
    path = "/api/facility/in-facility",
    tag = "Facility",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::scheduling::InFacility>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn in_facility(State(state): State<AppState>) -> HandlerResult {
    match state.scheduling.in_facility().await {
        Ok(v) => ok_json(v),
        Err(e) => error_to_response(e),
    }
}

/// `PUT /api/appointments/{id}/barrier` — record why a cancelled or missed appointment happened,
/// typically after a welfare call (CAP-1).
/// Needs `If-Match` with the appointment's version, the `ETag` of `GET /api/appointments/{id}`: none is `428`, a stale one `412` (OFH-10).
#[utoipa::path(
    put,
    path = "/api/appointments/{id}/barrier",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = BarrierBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::appointment::Appointment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn record_barrier(
    State(state): State<AppState>,
    Path(appointment_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<BarrierBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "appointment") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match state
        .scheduling
        .record_barrier_if_unchanged(appointment_id, body.barrier_code, expected, &ctx)
        .await
    {
        Ok(appt) => ok_json(appt),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/appointments/:id/check-in` — `Booked → Arrived`.
/// Needs `If-Match` with the appointment's version, the `ETag` of `GET /api/appointments/{id}`: none is `428`, a stale one `412` (OFH-10).
#[utoipa::path(
    post,
    path = "/api/appointments/{id}/check-in",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::appointment::Appointment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn check_in_appointment(
    State(state): State<AppState>,
    Path(appointment_id): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "appointment") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match state
        .scheduling
        .check_in_if_unchanged(appointment_id, expected, &ctx)
        .await
    {
        Ok(appt) => ok_json(appt),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/appointments/:id/complete` — `Arrived → Fulfilled`.
/// Needs `If-Match` with the appointment's version, the `ETag` of `GET /api/appointments/{id}`: none is `428`, a stale one `412` (OFH-10).
#[utoipa::path(
    post,
    path = "/api/appointments/{id}/complete",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::appointment::Appointment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn complete_appointment(
    State(state): State<AppState>,
    Path(appointment_id): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "appointment") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match state
        .scheduling
        .complete_if_unchanged(appointment_id, expected, &ctx)
        .await
    {
        Ok(appt) => ok_json(appt),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/appointments/:id/no-show` — `Booked → NoShow`.
/// Needs `If-Match` with the appointment's version, the `ETag` of `GET /api/appointments/{id}`: none is `428`, a stale one `412` (OFH-10).
#[utoipa::path(
    post,
    path = "/api/appointments/{id}/no-show",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::appointment::Appointment>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn mark_no_show(
    State(state): State<AppState>,
    Path(appointment_id): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "appointment") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match state
        .scheduling
        .mark_no_show_if_unchanged(appointment_id, expected, &ctx)
        .await
    {
        Ok(appt) => ok_json(appt),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/appointments/{id}/rebook-options` — two or three real alternative slots for this
/// appointment (CAP-5). Asking again while the offer stands returns the same offer. `options` is empty
/// when there is nothing to offer; hand the patient to a person then.
#[utoipa::path(
    get,
    path = "/api/appointments/{id}/rebook-options",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::rebooking::Offer>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rebook_options(
    State(state): State<AppState>,
    Path(appointment_id): Path<Uuid>,
) -> HandlerResult {
    match state.rebooking.offer(appointment_id).await {
        Ok(o) => ok_json(o),
        Err(e) => error_to_response(e),
    }
}

/// The appointment that was released and the one that replaced it.
#[derive(Debug, serde::Serialize, Deserialize, utoipa::ToSchema)]
pub struct Rebooked {
    pub old: crate::models::appointment::Appointment,
    pub new: crate::models::appointment::Appointment,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RebookBody {
    pub offer_id: Uuid,
    pub slot_id: Uuid,
}

/// `POST /api/appointments/{id}/rebook` — take one of the offered times. A slot that was not in the
/// offer is refused (400), a used offer is 409. The old appointment is released as `rescheduled` and the
/// new one booked in one transaction.
#[utoipa::path(
    post,
    path = "/api/appointments/{id}/rebook",
    tag = "Appointments",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = RebookBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Rebooked>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn rebook_appointment(
    State(state): State<AppState>,
    Path(appointment_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<RebookBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "appointment") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match state
        .rebooking
        .choose_if_unchanged(appointment_id, body.offer_id, body.slot_id, expected, &ctx)
        .await
    {
        Ok((old, new)) => ok_json(Rebooked { old, new }),
        Err(e) => error_to_response(e),
    }
}
