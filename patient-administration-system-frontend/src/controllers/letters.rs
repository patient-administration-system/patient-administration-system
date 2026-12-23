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

use crate::ask_again::AskAgain;
use crate::csrf;
use crate::models::{
    letter_template::list_active_templates,
    patient::{PICKER_PATIENTS, list_active_patients},
};
use crate::services::pas_api::{GenerateLetterRequest, PasApiError, generate_letter, once};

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
    let resp = render_form(&v, &ctx, &csrf_token, None, None, None).await?;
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
    let templates = list_active_templates(&ctx.db).await.map_err(Error::wrap)?;
    let patients = list_active_patients(PICKER_PATIENTS, "/letters/new").await;
    v.render(
        "letters/new.html",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "templates": templates,
            "patients_unreachable": patients.is_none(),
            // RCA-DECL-1: a list that could not be read is shown as such, by `patients_unreachable`.
            "patients": patients.unwrap_or(Vec::new()),
            "patients_limit": PICKER_PATIENTS,
            "csrf_token": csrf_token,
            // A new form is a new request.
            "form_key": Uuid::new_v4(),
            "ask_again": ask_again,
            "error": error,
            "result": result,
        }),
    )
}

/// Form payload for `POST /letters/new`. `channel` is a plain string
/// because the underlying PAS API expects the lowercase enum tag.
#[derive(Debug, Deserialize)]
pub struct ComposeForm {
    pub template_id: Uuid,
    pub person_id: Uuid,
    pub channel: String,
    pub form_key: Uuid,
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
        channel: form.channel.clone(),
        extra: serde_json::json!({}),
    };
    let (template, person) = (form.template_id.to_string(), form.person_id.to_string());
    let key = once(form.form_key, &[&template, &person, &form.channel]);
    let (error, result, ask_again) = match generate_letter(&req, &key).await {
        Ok(letter) => (
            None,
            Some(serde_json::json!({
                "id": letter.id,
                "subject": letter.rendered_subject,
                "body": letter.rendered_body,
                "channel": letter.channel,
                "status": letter.status,
            })),
            None,
        ),
        Err(e) if e.may_have_been_done() => {
            tracing::warn!(error = %e, "the PAS did not say whether it made the letter");
            let ask_again = AskAgain {
                action: "/letters/new",
                form_key: form.form_key,
                fields: vec![
                    ("template_id", template),
                    ("person_id", person),
                    ("channel", form.channel),
                ],
            };
            (None, None, Some(ask_again))
        }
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
                    "The PAS API could not be reached, so nothing was done. Try again in a few minutes.".to_string()
                }
            };
            (Some(msg), None, None)
        }
    };

    let resp = render_form(&v, &ctx, &csrf_token, error, result, ask_again).await?;
    Ok((jar, resp))
}
