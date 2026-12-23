//! Appointment booking — `GET /appointments/new` (form) + `POST` (submit).
//!
//! The form lists every free slot from every active schedule in the next
//! `SLOT_HORIZON_DAYS` days, labeled with `service · date time → time`,
//! and a patient picker. Submit calls `POST /api/slots/{slot_id}/book` on
//! the PAS Axum API so the transactional booking path runs in the system
//! of record.
//!
//! No JS-driven schedule→slot dependent dropdown; one flat picker per
//! booking. This keeps the page axa-prelude-only (no axum::extract::Query
//! re-export needed) and avoids round-tripping through the GET form.

use crate::tpl::json;
use crate::views::Views;
use axa::prelude::*;
use axum::Extension;
use axum_extra::extract::cookie::CookieJar;
use serde::Deserialize;
use uuid::Uuid;

use crate::ask_again::AskAgain;
use crate::clinic_time::Clock;
use crate::csrf;
use crate::models::{
    patient::{PICKER_PATIENTS, list_active_patients},
    schedule::{list_active_schedules, list_free_slots},
};
use crate::services::pas_api::{BookSlotRequest, PasApiError, book_slot, once};

const SLOT_HORIZON_DAYS: i64 = 14;

pub fn routes() -> Routes {
    Routes::new()
        .prefix("/appointments")
        .add("/new", get(new_form).post(submit))
}

#[derive(Debug, serde::Serialize)]
struct LabeledSlot {
    id: Uuid,
    label: String,
}

/// `GET /appointments/new` — render the picker form.
pub async fn new_form(
    Extension(v): Extension<Views>,
    State(ctx): State<AppContext>,
    jar: CookieJar,
) -> Result<(CookieJar, Response)> {
    let (csrf_token, jar) = csrf::ensure_token(jar, &ctx.environment);
    let resp = render_form(&v, &ctx, &csrf_token, None, None, None).await?;
    Ok((jar, resp))
}

#[derive(Debug, Deserialize)]
pub struct BookForm {
    pub slot_id: Uuid,
    pub person_id: Uuid,
    pub form_key: Uuid,
    pub csrf_token: String,
}

/// `POST /appointments/new` — verify CSRF then submit the booking.
pub async fn submit(
    Extension(v): Extension<Views>,
    State(ctx): State<AppContext>,
    jar: CookieJar,
    Form(form): Form<BookForm>,
) -> Result<(CookieJar, Response)> {
    csrf::verify_token(&jar, &form.csrf_token)?;
    let (csrf_token, jar) = csrf::ensure_token(jar, &ctx.environment);
    let req = BookSlotRequest {
        person_id: form.person_id,
    };
    let (slot, person) = (form.slot_id.to_string(), form.person_id.to_string());
    let key = once(form.form_key, &[&slot, &person]);
    let (error, result, ask_again) = match book_slot(form.slot_id, &req, &key).await {
        Ok(out) => (
            None,
            Some(serde_json::json!({
                "appointment_id": out.id,
                "person_id": out.person_id,
                "when": Clock::of_the_clinic().span(out.start_datetime, out.end_datetime),
                "status": out.status,
            })),
            None,
        ),
        Err(e) if e.may_have_been_done() => {
            tracing::warn!(error = %e, "the PAS did not say whether it booked the slot");
            let ask_again = AskAgain {
                action: "/appointments/new",
                form_key: form.form_key,
                fields: vec![("slot_id", slot), ("person_id", person)],
            };
            (None, None, Some(ask_again))
        }
        Err(e) => (Some(format_err(e)), None, None),
    };
    let resp = render_form(&v, &ctx, &csrf_token, error, result, ask_again).await?;
    Ok((jar, resp))
}

async fn render_form(
    v: &Views,
    ctx: &AppContext,
    csrf_token: &str,
    error: Option<String>,
    result: Option<serde_json::Value>,
    ask_again: Option<AskAgain>,
) -> Result<Response> {
    let schedules = list_active_schedules(&ctx.db).await.map_err(Error::wrap)?;
    let clock = Clock::of_the_clinic();
    let mut labeled: Vec<LabeledSlot> = Vec::new();
    for s in &schedules {
        let slots = list_free_slots(&ctx.db, s.id, SLOT_HORIZON_DAYS, &clock)
            .await
            .map_err(Error::wrap)?;
        for slot in slots {
            labeled.push(LabeledSlot {
                id: slot.id,
                label: format!("{} · {}", s.service_type, slot.label),
            });
        }
    }
    let patients = list_active_patients(PICKER_PATIENTS, "/appointments/new").await;
    v.render(
        "appointments/new.html",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "slots": labeled,
            "time_zone": clock.name,
            "patients_unreachable": patients.is_none(),
            // RCA-DECL-1: a list that could not be read is shown as such, by `patients_unreachable`.
            "patients": patients.unwrap_or(Vec::new()),
            "patients_limit": PICKER_PATIENTS,
            "horizon_days": SLOT_HORIZON_DAYS,
            "csrf_token": csrf_token,
            // A new form is a new request.
            "form_key": Uuid::new_v4(),
            "ask_again": ask_again,
            "error": error,
            "result": result,
        }),
    )
}

fn format_err(e: PasApiError) -> String {
    tracing::warn!(error = %e, "appointment booking to PAS API failed");
    match e {
        PasApiError::Status { status: 404, .. } => {
            "The selected slot or patient could not be found.".to_string()
        }
        PasApiError::Status { status: 409, .. } => {
            "That slot is no longer free or overlaps another appointment.".to_string()
        }
        PasApiError::Status {
            status: 400 | 422, ..
        } => "The booking request could not be accepted. Check the selected fields.".to_string(),
        PasApiError::Status { .. } => {
            "The PAS API could not complete the booking right now.".to_string()
        }
        PasApiError::Http(_) | PasApiError::MalformedResponse => {
            "The PAS API could not be reached, so nothing was done. Try again in a few minutes."
                .to_string()
        }
    }
}
