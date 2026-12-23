//! Letter composer controller.
//!
//! `GET /letters/new` renders the compose form (template + patient + channel
//! picker). `POST /letters/new` calls the PAS Axum API
//! (`POST /api/letters/generate`) so the actual letter generation runs
//! through the PAS service layer — audit row + outbox event + Tera render
//! all happen server-side in the system of record. This UI just
//! ferries form data.

use crate::tpl::json;
use crate::views::Views;
use axa::prelude::*;
use axum::Extension;
use axum_extra::extract::cookie::CookieJar;
use serde::Deserialize;
use uuid::Uuid;

use crate::csrf;
use crate::models::{
    letter_template::list_active_templates,
    patient::{PICKER_PATIENTS, list_active_patients},
};
use crate::services::pas_api::{GenerateLetterRequest, PasApiError, generate_letter};

pub fn routes() -> Routes {
    Routes::new()
        .prefix("/letters")
        .add("/new", get(new_form).post(submit))
}

/// `GET /letters/new` — compose form.
pub async fn new_form(
    Extension(v): Extension<Views>,
    State(ctx): State<AppContext>,
    jar: CookieJar,
) -> Result<(CookieJar, Response)> {
    let (csrf_token, jar) = csrf::ensure_token(jar, &ctx.environment);
    let templates = list_active_templates(&ctx.db).await.map_err(Error::wrap)?;
    let patients = list_active_patients(PICKER_PATIENTS).await;
    let resp = v.render(
        "letters/new.html",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "templates": templates,
            "patients_unreachable": patients.is_none(),
            // RCA-DECL-1: a list that could not be read is shown as such, by `patients_unreachable`.
            "patients": patients.unwrap_or(Vec::new()),
            "patients_limit": PICKER_PATIENTS,
            "csrf_token": csrf_token,
            "error": serde_json::Value::Null,
            "result": serde_json::Value::Null,
        }),
    )?;
    Ok((jar, resp))
}

/// Form payload for `POST /letters/new`. `channel` is a plain string
/// because the underlying PAS API expects the lowercase enum tag.
#[derive(Debug, Deserialize)]
pub struct ComposeForm {
    pub template_id: Uuid,
    pub person_id: Uuid,
    pub channel: String,
    pub csrf_token: String,
}

/// `POST /letters/new` — verify CSRF, call the PAS API to generate the
/// letter, then re-render the form page with either the rendered letter
/// inline or an error banner.
pub async fn submit(
    Extension(v): Extension<Views>,
    State(ctx): State<AppContext>,
    jar: CookieJar,
    Form(form): Form<ComposeForm>,
) -> Result<(CookieJar, Response)> {
    csrf::verify_token(&jar, &form.csrf_token)?;
    let (csrf_token, jar) = csrf::ensure_token(jar, &ctx.environment);
    let req = GenerateLetterRequest {
        template_id: form.template_id,
        person_id: form.person_id,
        appointment_id: None,
        channel: form.channel,
        extra: serde_json::json!({}),
    };
    let (error, result) = match generate_letter(&req).await {
        Ok(letter) => (
            serde_json::Value::Null,
            serde_json::json!({
                "id": letter.id,
                "subject": letter.rendered_subject,
                "body": letter.rendered_body,
                "channel": letter.channel,
                "status": letter.status,
            }),
        ),
        Err(e) => {
            tracing::warn!(error = %e, "letter generation to PAS API failed");
            let msg = match e {
                PasApiError::Status { status: 403, .. } => {
                    "This letter cannot be sent on the selected channel due to patient consent or preferences."
                        .to_string()
                }
                PasApiError::Status { status: 404, .. } => {
                    "The selected template or patient could not be found.".to_string()
                }
                PasApiError::Status {
                    status: 400 | 422, ..
                } => "The letter request could not be accepted. Check the selected fields."
                    .to_string(),
                PasApiError::Status { .. } => {
                    "The PAS API could not generate the letter right now.".to_string()
                }
                PasApiError::Http(_) | PasApiError::MalformedResponse => {
                    "The PAS API could not be reached right now.".to_string()
                }
            };
            (serde_json::Value::String(msg), serde_json::Value::Null)
        }
    };

    let templates = list_active_templates(&ctx.db).await.map_err(Error::wrap)?;
    let patients = list_active_patients(PICKER_PATIENTS).await;
    let resp = v.render(
        "letters/new.html",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "templates": templates,
            "patients_unreachable": patients.is_none(),
            // RCA-DECL-1: a list that could not be read is shown as such, by `patients_unreachable`.
            "patients": patients.unwrap_or(Vec::new()),
            "patients_limit": PICKER_PATIENTS,
            "csrf_token": csrf_token,
            "error": error,
            "result": result,
        }),
    )?;
    Ok((jar, resp))
}
