//! REST handlers for letter templates + generated letters.

use crate::db::sql::Transact;
use axa::extract::{Json, Path};
use axum::{extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::api::rest::handlers::{audit_ctx, ok_json};
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::communication::templates;
use crate::db::repositories::audit::AuditLogRepository;
use crate::db::repositories::letter::LetterRepository;
use crate::models::communication::{DeliveryChannel, LetterTemplate};

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct GenerateLetterBody {
    pub template_id: Uuid,
    pub person_id: Uuid,
    pub channel: DeliveryChannel,
    #[serde(default)]
    pub appointment_id: Option<Uuid>,
    #[serde(default)]
    pub extra: Value,
}

/// A letter rendered for one person, not stored.
#[derive(Debug, serde::Serialize, Deserialize, utoipa::ToSchema)]
pub struct Preview {
    pub rendered_subject: String,
    pub rendered_body: String,
    pub locale: String,
    pub sms: crate::communication::sms_length::SmsLength,
}

/// One language of a template group, with what its body would cost as a text.
#[derive(Debug, serde::Serialize, Deserialize, utoipa::ToSchema)]
pub struct TemplateVariant {
    pub template: LetterTemplate,
    #[schema(required = true)]
    pub sms: Option<crate::communication::sms_length::SmsLength>,
}

/// The templates created together, one per language.
#[derive(Debug, serde::Serialize, Deserialize, utoipa::ToSchema)]
pub struct TemplateGroup {
    pub name: String,
    pub variants: Vec<TemplateVariant>,
}

/// `POST /api/letter-templates` — create a template.
#[utoipa::path(
    post,
    path = "/api/letter-templates",
    tag = "Letter templates",
    request_body = LetterTemplate,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::communication::LetterTemplate>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn create_template(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut body): Json<LetterTemplate>,
) -> HandlerResult {
    if let Err(e) = crate::communication::validate_template_syntax(&body.subject, &body.body_tera) {
        return error_to_response(e);
    }
    if let Err(e) = templates::validate_locale(&body.locale) {
        return error_to_response(e);
    }
    if body.active {
        // An active template must come with every required language (CAP-9).
        let locales =
            match templates::active_locales_after(&state.db, &body.name, Some(&body)).await {
                Ok(l) => l,
                Err(e) => return error_to_response(e),
            };
        if let Err(e) = templates::check_complete(&locales, &templates::required_locales()) {
            return error_to_response(e);
        }
    }
    if body.id == Uuid::nil() {
        body.id = Uuid::new_v4();
    }
    body.created_at = jiff::Timestamp::now();
    body.updated_at = body.created_at;
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let run = async {
        let txn = state.db.begin_txn().await?;
        let t = LetterRepository::create_template(&txn, &body).await?;
        AuditLogRepository::log(
            &txn,
            "letter_template",
            t.id,
            "create",
            None,
            Some(patient_administration_system_domain::jsonx::snapshot(&t)),
            &ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok::<_, Error>(t)
    };
    match run.await {
        Ok(t) => ok_json(t),
        Err(e) => error_to_response(e),
    }
}

/// `PUT /api/letter-templates/{id}` — administrators edit a template's
/// subject, body, channels, required variables and active flag. The Tera
/// source is validated before it is stored so a typo cannot break reminders.
/// Needs `If-Match` with the template's version, the `ETag` of `GET /api/letter-templates/{id}`: none is `428`,
/// a stale one `412` (OFH-11).
#[utoipa::path(
    put,
    path = "/api/letter-templates/{id}",
    tag = "Letter templates",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = LetterTemplate,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::communication::LetterTemplate>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn update_template(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(mut body): Json<LetterTemplate>,
) -> HandlerResult {
    let expected =
        match crate::api::rest::concurrency::require_if_match(&headers, "letter template") {
            Ok(t) => t,
            Err(e) => return error_to_response(e),
        };
    body.id = id;
    if let Err(e) = crate::communication::validate_template_syntax(&body.subject, &body.body_tera) {
        return error_to_response(e);
    }
    if let Err(e) = templates::validate_locale(&body.locale) {
        return error_to_response(e);
    }
    // After this edit the group must still be empty of active variants or have every required language.
    match templates::active_locales_after(&state.db, &body.name, Some(&body)).await {
        Ok(locales) => {
            if let Err(e) = templates::check_complete(&locales, &templates::required_locales()) {
                return error_to_response(e);
            }
        }
        Err(e) => return error_to_response(e),
    }
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let before = LetterRepository::find_template_by_id(&state.db, id).await;
    let run = async {
        let txn = state.db.begin_txn().await?;
        LetterRepository::lock_template_if_current(&txn, id, expected).await?;
        let t = LetterRepository::update_template(&txn, &body).await?;
        // WhatsApp's provider approved the words, so other words need its approval again (FR-142).
        if before.as_ref().is_ok_and(|b| {
            b.as_ref()
                .is_none_or(|b| b.body_tera != t.body_tera || b.subject != t.subject)
        }) {
            crate::communication::whatsapp::end_approval(&txn, t.id, &ctx).await?;
        }
        AuditLogRepository::log(
            &txn,
            "letter_template",
            t.id,
            "update",
            before
                .ok()
                .flatten()
                .and_then(|b| serde_json::to_value(b).ok()),
            Some(patient_administration_system_domain::jsonx::snapshot(&t)),
            &ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok::<_, Error>(t)
    };
    match run.await {
        Ok(t) => ok_json(t),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/letter-templates/:id`.
#[utoipa::path(
    get,
    path = "/api/letter-templates/{id}",
    tag = "Letter templates",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::communication::LetterTemplate>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_template(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match LetterRepository::find_template_by_id(&state.db, id).await {
        Ok(Some(t)) => ok_json(t),
        Ok(None) => error_to_response(Error::not_found(format!("letter template {id}"))),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/letter-templates` — list active templates.
#[utoipa::path(
    get,
    path = "/api/letter-templates",
    tag = "Letter templates",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::communication::LetterTemplate>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_templates(State(state): State<AppState>) -> HandlerResult {
    match LetterRepository::list_active_templates(&state.db).await {
        Ok(rows) => ok_json(rows),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PatientLettersQuery {
    /// `portal`, `email`, ... — omit for every channel.
    pub channel: Option<String>,
}

/// `GET /api/patients/{id}/letters?channel=portal` — one page of a patient's letters (default 50),
/// newest first, with `meta.next` for older ones (NFR-23, audit PA-14). The patient portal reads `channel=portal`.
#[utoipa::path(
    get,
    path = "/api/patients/{id}/letters",
    tag = "Patients",
    params(("id" = String, Path, description = "Path parameter `id`"), PatientLettersQuery, crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::communication::GeneratedLetter>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_patient_letters(
    State(state): State<AppState>,
    Path(person_id): Path<Uuid>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    axum::extract::Query(q): axum::extract::Query<PatientLettersQuery>,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 50) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    let channel = match q.channel.as_deref() {
        None | Some("") => None,
        Some(c) => match crate::db::repositories::letter::delivery_channel_from_str(c) {
            Ok(c) => Some(c),
            Err(_) => {
                return error_to_response(Error::validation(
                    "channel is not one of the delivery channels",
                ));
            }
        },
    };
    match LetterRepository::page_for_person(&state.db, person_id, channel, page.rows()).await {
        Ok(rows) => crate::api::rest::handlers::ok_cursor_page(&page, rows),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PreviewLetterBody {
    pub template_id: Uuid,
    pub person_id: Uuid,
    #[serde(default)]
    pub extra: Value,
}

/// `POST /api/letters/preview` — render a letter as it would be sent, without storing or sending it. A
/// missing template variable is a 400 that names it.
#[utoipa::path(
    post,
    path = "/api/letters/preview",
    tag = "Letters",
    request_body = PreviewLetterBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Preview>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn preview_letter(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<PreviewLetterBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    match state
        .communication
        .preview_letter(body.template_id, body.person_id, body.extra, &ctx)
        .await
    {
        Ok((rendered_subject, rendered_body, locale)) => ok_json(Preview {
            sms: crate::communication::sms_length::analyze(&rendered_body),
            rendered_subject,
            rendered_body,
            locale,
        }),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/letters/generate` — render + persist a letter (proxies to
/// `person-service` to fetch the person snapshot).
#[utoipa::path(
    post,
    path = "/api/letters/generate",
    tag = "Letters",
    request_body = GenerateLetterBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::communication::GeneratedLetter>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn generate_letter(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<GenerateLetterBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    match state
        .communication
        .generate_letter(
            body.template_id,
            body.person_id,
            body.appointment_id,
            body.channel,
            body.extra,
            &ctx,
        )
        .await
    {
        Ok(l) => ok_json(l),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/letters/:id`.
#[utoipa::path(
    get,
    path = "/api/letters/{id}",
    tag = "Letters",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::communication::GeneratedLetter>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_letter(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match LetterRepository::find_generated_letter_by_id(&state.db, id).await {
        Ok(Some(l)) => ok_json(l),
        Ok(None) => error_to_response(Error::not_found(format!("generated letter {id}"))),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/letters/:id/sent` — operator marks a letter as delivered.
#[utoipa::path(
    post,
    path = "/api/letters/{id}/sent",
    tag = "Letters",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::communication::GeneratedLetter>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn mark_sent(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let run = async {
        let txn = state.db.begin_txn().await?;
        let l = LetterRepository::mark_sent(&txn, id).await?;
        AuditLogRepository::log(
            &txn,
            "generated_letter",
            id,
            "mark_sent",
            None,
            Some(patient_administration_system_domain::jsonx::snapshot(&l)),
            &ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok::<_, Error>(l)
    };
    match run.await {
        Ok(l) => ok_json(l),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/letters/:id/failed`.
#[utoipa::path(
    post,
    path = "/api/letters/{id}/failed",
    tag = "Letters",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::communication::GeneratedLetter>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn mark_failed(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let run = async {
        let txn = state.db.begin_txn().await?;
        let l = LetterRepository::mark_failed(&txn, id).await?;
        AuditLogRepository::log(
            &txn,
            "generated_letter",
            id,
            "mark_failed",
            None,
            Some(patient_administration_system_domain::jsonx::snapshot(&l)),
            &ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok::<_, Error>(l)
    };
    match run.await {
        Ok(l) => ok_json(l),
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct VariantBody {
    pub locale: String,
    pub subject: String,
    pub body_tera: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct GroupBody {
    pub name: String,
    #[serde(default)]
    pub channels: Vec<DeliveryChannel>,
    #[serde(default)]
    pub required_variables: Vec<String>,
    pub variants: Vec<VariantBody>,
}

/// `POST /api/letter-template-groups`: create every language variant of one message together, or none.
/// The set must cover every required language (`PAS_REQUIRED_LOCALES`, default English and Welsh). The
/// answer shows, for each variant, how many text segments it costs: Welsh circumflex letters make a
/// text cost more than twice as much, and the writer should see that before it goes out.
#[utoipa::path(
    post,
    path = "/api/letter-template-groups",
    tag = "Letter template groups",
    request_body = GroupBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<TemplateGroup>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn create_group(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<GroupBody>,
) -> HandlerResult {
    let name = body.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 100 {
        return error_to_response(Error::validation("name must be 1 to 100 characters"));
    }
    let required = templates::required_locales();
    let mut seen: Vec<String> = Vec::new();
    for v in &body.variants {
        if let Err(e) = templates::validate_locale(&v.locale)
            .map_err(crate::Error::from)
            .and_then(|_| crate::communication::validate_template_syntax(&v.subject, &v.body_tera))
        {
            return error_to_response(e);
        }
        if seen.contains(&v.locale) {
            return error_to_response(Error::validation(format!(
                "locale {} is listed twice",
                v.locale
            )));
        }
        seen.push(v.locale.clone());
    }
    // An empty set is "complete" for an inactive group, but is no group at all here.
    if seen.is_empty() {
        return error_to_response(Error::validation("variants must not be empty"));
    }
    if let Err(e) = templates::check_complete(&seen, &required) {
        return error_to_response(e);
    }
    match LetterRepository::list_active_by_name(&state.db, &name).await {
        Ok(existing) if !existing.is_empty() => {
            return error_to_response(Error::conflict(
                "an active template of that name already exists; edit its variants instead",
            ));
        }
        Ok(_) => {}
        Err(e) => return error_to_response(e),
    }
    let now = jiff::Timestamp::now();
    let channels = if body.channels.is_empty() {
        vec![DeliveryChannel::Print]
    } else {
        body.channels.clone()
    };
    let made: Vec<LetterTemplate> = body
        .variants
        .iter()
        .map(|v| {
            let mut t = LetterTemplate::new(name.clone(), v.subject.clone(), v.body_tera.clone());
            t.locale = v.locale.clone();
            t.channels = channels.clone();
            t.required_variables = body.required_variables.clone();
            t.created_at = now;
            t.updated_at = now;
            t
        })
        .collect();
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let to_save = made.clone();
    let saved = state
        .db
        .in_txn::<_, Vec<LetterTemplate>>(|txn| {
            Box::pin(async move {
                let mut out = Vec::new();
                for t in &to_save {
                    let s = LetterRepository::create_template(txn, t).await?;
                    AuditLogRepository::log(
                        txn,
                        "letter_template",
                        s.id,
                        "create",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&s)),
                        &ctx,
                    )
                    .await?;
                    out.push(s);
                }
                Ok(out)
            })
        })
        .await;
    match saved {
        Ok(rows) => {
            let variants = rows
                .into_iter()
                .map(|t| TemplateVariant {
                    sms: templates::sample_sms(&t.body_tera, &t.locale),
                    template: t,
                })
                .collect();
            ok_json(TemplateGroup { name, variants })
        }
        Err(e) => error_to_response(e),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CheckSmsBody {
    pub body_tera: String,
    #[serde(default)]
    pub locale: Option<String>,
}

/// `POST /api/letter-templates/check-sms`: what a body would cost as a text, rendered with typical
/// values, with the character that forced the longer encoding named.
#[utoipa::path(
    post,
    path = "/api/letter-templates/check-sms",
    tag = "Letter templates",
    request_body = CheckSmsBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::communication::sms_length::SmsLength>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn check_sms(Json(b): Json<CheckSmsBody>) -> HandlerResult {
    if let Err(e) = crate::communication::validate_template_syntax("", &b.body_tera) {
        return error_to_response(e);
    }
    match templates::sample_sms(&b.body_tera, b.locale.as_deref().unwrap_or("en-001")) {
        Some(len) => ok_json(len),
        None => error_to_response(Error::validation(
            "the body does not render with typical values, so its length cannot be estimated",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderValue, StatusCode};
    use std::sync::Arc;

    #[tokio::test]
    async fn letter_handlers_cover_validation_and_closed_db_error_paths() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let state = AppState::new(
            pool,
            Arc::new(crate::streaming::InMemoryEventPublisher::new()),
        );
        let headers = HeaderMap::new();
        let id = Uuid::new_v4();

        // create_template: active hits DB error, inactive with nil id hits DB error in txn.
        let mut active_tpl = LetterTemplate::new("appt".into(), "Hi".into(), "Body".into());
        active_tpl.active = true;
        assert_ne!(
            create_template(State(state.clone()), headers.clone(), Json(active_tpl))
                .await
                .status(),
            StatusCode::OK
        );

        let mut inactive_tpl = LetterTemplate::new("appt".into(), "Hi".into(), "Body".into());
        inactive_tpl.id = Uuid::nil();
        inactive_tpl.active = false;
        assert_ne!(
            create_template(State(state.clone()), headers.clone(), Json(inactive_tpl))
                .await
                .status(),
            StatusCode::OK
        );

        // update_template: bad locale and DB error on active_locales_after.
        let mut if_match = HeaderMap::new();
        if_match.insert(
            axum::http::header::IF_MATCH,
            HeaderValue::from_str(&format!("\"{}\"", jiff::Timestamp::now())).expect("hdr"),
        );
        let mut bad_loc = LetterTemplate::new("appt".into(), "Hi".into(), "Body".into());
        bad_loc.locale = "not_a_locale".into();
        assert_eq!(
            update_template(
                State(state.clone()),
                if_match.clone(),
                Path(id),
                Json(bad_loc)
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
        let ok_loc = LetterTemplate::new("appt".into(), "Hi".into(), "Body".into());
        assert_ne!(
            update_template(State(state.clone()), if_match, Path(id), Json(ok_loc))
                .await
                .status(),
            StatusCode::OK
        );

        // Reads on closed DB.
        assert_ne!(
            get_template(State(state.clone()), Path(id)).await.status(),
            StatusCode::OK
        );
        assert_ne!(
            list_templates(State(state.clone())).await.status(),
            StatusCode::OK
        );
        assert_ne!(
            list_patient_letters(
                State(state.clone()),
                Path(id),
                axum::extract::OriginalUri("/".parse().expect("uri")),
                axum::extract::Query(PatientLettersQuery { channel: None }),
            )
            .await
            .status(),
            StatusCode::OK
        );

        // create_group: empty name, empty variants, and DB error with valid required locales.
        let empty_name = GroupBody {
            name: "  ".into(),
            channels: vec![],
            required_variables: vec![],
            variants: vec![],
        };
        assert_eq!(
            create_group(State(state.clone()), headers.clone(), Json(empty_name))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        let empty_vars = GroupBody {
            name: "welcome".into(),
            channels: vec![],
            required_variables: vec![],
            variants: vec![],
        };
        assert_ne!(
            create_group(State(state.clone()), headers.clone(), Json(empty_vars))
                .await
                .status(),
            StatusCode::OK
        );
        let full_vars = GroupBody {
            name: "welcome".into(),
            channels: vec![],
            required_variables: vec![],
            variants: templates::required_locales()
                .into_iter()
                .map(|locale| VariantBody {
                    locale,
                    subject: "Hello".into(),
                    body_tera: "Welcome".into(),
                })
                .collect(),
        };
        assert_ne!(
            create_group(State(state), headers, Json(full_vars))
                .await
                .status(),
            StatusCode::OK
        );

        // check_sms: valid syntax with missing unknown variable fails sample rendering -> 400.
        let bad_sms = check_sms(Json(CheckSmsBody {
            body_tera: "Hello {{ unknown_var_xyz }}".into(),
            locale: None,
        }))
        .await;
        assert_eq!(bad_sms.status(), StatusCode::BAD_REQUEST);
    }
}
