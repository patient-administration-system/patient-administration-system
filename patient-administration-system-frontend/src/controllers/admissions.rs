//! Admission flow — `GET /admissions/new` form + `POST /admissions/new`
//! submit. The actual admission writes go through the PAS Axum API so
//! the transactional `AdtService::admit` path (encounter creation, bed
//! lock + flip to occupied, audit + outbox) runs in the system of record.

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
    bed::{count_available, list_available},
    patient::{PICKER_PATIENTS, list_active_patients},
};
use crate::services::pas_api::{AdmitRequest, PasApiError, admit, once};

pub fn routes() -> Routes {
    Routes::new()
        .prefix("/admissions")
        .add("/new", get(new_form).post(submit))
}

/// `GET /admissions/new` — render the form. Sets the `pas_csrf` cookie
/// (if missing) and threads the matching token into the hidden form
/// field so the subsequent POST can pass [`csrf::verify_token`].
pub async fn new_form(
    Extension(v): Extension<Views>,
    State(ctx): State<AppContext>,
    jar: CookieJar,
) -> Result<(CookieJar, Response)> {
    let (csrf_token, jar) = csrf::ensure_token(jar, &ctx.environment);
    let resp = render_form(&v, &ctx, &csrf_token, Outcome::default()).await?;
    Ok((jar, resp))
}

/// What came of a submitted form.
#[derive(Default)]
struct Outcome {
    error: Option<String>,
    result: Option<serde_json::Value>,
    /// Set when the PAS did not say whether it admitted the patient (FND-96).
    ask_again: Option<AskAgain>,
}

async fn render_form(
    v: &Views,
    ctx: &AppContext,
    csrf_token: &str,
    outcome: Outcome,
) -> Result<Response> {
    let patients = list_active_patients(PICKER_PATIENTS, "/admissions/new").await;
    let beds = list_available(&ctx.db).await.map_err(Error::wrap)?;
    let total_beds = count_available(&ctx.db).await.map_err(Error::wrap)?;
    let clock = Clock::of_the_clinic();
    v.render(
        "admissions/new.html",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "patients_unreachable": patients.is_none(),
            // RCA-DECL-1: a list that could not be read is shown as such, by `patients_unreachable`.
            "patients": patients.unwrap_or(Vec::new()),
            "patients_limit": PICKER_PATIENTS,
            "total_beds": total_beds,
            "beds": beds,
            "csrf_token": csrf_token,
            // A new form is a new request.
            "form_key": Uuid::new_v4(),
            "time_zone": clock.name,
            "time_zone_is_set": clock.is_set,
            "ask_again": outcome.ask_again,
            "error": outcome.error,
            "result": outcome.result,
        }),
    )
}

#[derive(Debug, Deserialize)]
pub struct AdmitForm {
    pub person_id: Uuid,
    pub bed_id: Uuid,
    /// When it was, on the clinic's clock; blank or `now` is now (NFR-42).
    #[serde(default)]
    pub admitted_at: String,
    pub form_key: Uuid,
    pub csrf_token: String,
}

/// `POST /admissions/new` — verify CSRF, call `POST /api/admissions` on
/// the PAS binary, then re-render the page with the result.
pub async fn submit(
    Extension(v): Extension<Views>,
    State(ctx): State<AppContext>,
    jar: CookieJar,
    Form(form): Form<AdmitForm>,
) -> Result<(CookieJar, Response)> {
    csrf::verify_token(&jar, &form.csrf_token)?;
    let (csrf_token, jar) = csrf::ensure_token(jar, &ctx.environment);
    let clock = Clock::of_the_clinic();
    let mut entered = form.admitted_at.trim().to_string();
    if entered.eq_ignore_ascii_case("now") {
        entered.clear();
    }
    let admitted_at = clock.instant(&entered);
    if admitted_at.is_none() && !entered.is_empty() {
        let outcome = Outcome {
            error: Some(if clock.is_set {
                format!(
                    "The time admitted is not a date and a time on the clinic's clock ({}). Nothing was done.",
                    clock.name
                )
            } else {
                "A time cannot be entered: no time zone is set (PAS_TIMEZONE). Nothing was done."
                    .to_string()
            }),
            ..Outcome::default()
        };
        let resp = render_form(&v, &ctx, &csrf_token, outcome).await?;
        return Ok((jar, resp));
    }
    let req = AdmitRequest {
        person_id: form.person_id,
        bed_id: form.bed_id,
        admitted_at,
    };
    let (person, bed) = (form.person_id.to_string(), form.bed_id.to_string());
    let outcome = match admit(&req, &once(form.form_key, &[&person, &bed, &entered])).await {
        Ok(out) => Outcome {
            result: Some(serde_json::json!({
                "admission_id": out.admission.id,
                "encounter_id": out.encounter.id,
                "person_id": out.encounter.person_id,
                "bed_id": out.admission.bed_id,
                "admitted_at": clock.to_the_second(out.admission.admitted_at),
            })),
            ..Outcome::default()
        },
        Err(e) if e.may_have_been_done() => {
            tracing::warn!(error = %e, "the PAS did not say whether it admitted the patient");
            Outcome {
                ask_again: Some(AskAgain {
                    action: "/admissions/new",
                    form_key: form.form_key,
                    fields: vec![
                        ("person_id", person),
                        ("bed_id", bed),
                        ("admitted_at", entered),
                    ],
                }),
                ..Outcome::default()
            }
        }
        Err(e) => Outcome {
            error: Some(format_err(e)),
            ..Outcome::default()
        },
    };
    let resp = render_form(&v, &ctx, &csrf_token, outcome).await?;
    Ok((jar, resp))
}

fn format_err(e: PasApiError) -> String {
    tracing::warn!(error = %e, "admission submission to PAS API failed");
    match e {
        PasApiError::Status { status: 404, .. } => {
            "The selected patient or bed could not be found.".to_string()
        }
        PasApiError::Status { status: 409, .. } => {
            "That bed is no longer available or the admission conflicts with the current state."
                .to_string()
        }
        PasApiError::Status {
            status: 400 | 422, ..
        } => "The admission request could not be accepted. Check the patient, the bed and the time admitted. The time \
              cannot be in the future, before the patient's last stay ended, or before the last patient left that bed."
            .to_string(),
        PasApiError::Status { .. } => {
            "The PAS API could not complete the admission right now.".to_string()
        }
        PasApiError::Http(_) | PasApiError::MalformedResponse => {
            "The PAS API could not be reached, so nothing was done. Try again in a few minutes."
                .to_string()
        }
    }
}
