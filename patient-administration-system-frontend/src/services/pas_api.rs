//! Thin reqwest client wrapping the PAS Axum REST API.
//!
//! Used for *write* flows where patient-administration-system-frontend can't (or shouldn't) bypass
//! the PAS service layer — e.g. letter generation, which must write an
//! audit row, persist the generated letter, and emit a `LetterGenerated`
//! outbox event. And for one thing about reads: [`record_shown`] tells the PAS whose data a page
//! is about to show, and to whom (FND-94).

use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Base URL of the PAS Axum API. Configurable via the `PAS_API_URL` env
/// var; defaults to the conventional dev port the PAS binary listens on.
fn base_url() -> String {
    std::env::var("PAS_API_URL").unwrap_or_else(|_| "http://localhost:8080".to_string())
}

/// Optional bearer credential for calling an authenticated PAS API (`PAS_API_TOKEN_FILE`,
/// matching the SvelteKit BFF's rotating token file, else `PAS_API_TOKEN`).
fn bearer_token() -> Option<String> {
    if let Ok(path) = std::env::var("PAS_API_TOKEN_FILE") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return std::fs::read_to_string(trimmed)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
    }
    std::env::var("PAS_API_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn client() -> Result<&'static reqwest::Client, PasApiError> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    super::ensure_tls_provider();
    let built = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    Ok(CLIENT.get_or_init(|| built))
}

#[derive(Debug, Serialize)]
pub struct GenerateLetterRequest {
    pub template_id: Uuid,
    pub person_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub appointment_id: Option<Uuid>,
    pub channel: String,
    pub extra: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct GeneratedLetter {
    pub id: Uuid,
    pub person_id: Uuid,
    pub template_id: Uuid,
    pub rendered_subject: String,
    pub rendered_body: String,
    pub channel: String,
    pub status: String,
}

#[derive(Debug, thiserror::Error)]
pub enum PasApiError {
    #[error("PAS API HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("PAS API returned status {status}: {message}")]
    Status { status: u16, message: String },
    #[error("PAS API response missing expected `data` field")]
    MalformedResponse,
}

impl PasApiError {
    /// Whether the PAS may have done what was asked: no answer, half an answer, a failure on its side or in between, or
    /// the first request with this key still running. The page then says that it does not know (FND-96).
    pub fn may_have_been_done(&self) -> bool {
        match self {
            Self::Http(e) => !e.is_connect() && !e.is_builder(),
            Self::MalformedResponse => true,
            Self::Status { status, message } => {
                *status >= 500 || (*status == 409 && message.contains("Idempotency-Key"))
            }
        }
    }
}

/// The key that makes a form's request safe to send again (FND-96): the PAS does a request with the same key once. It holds
/// what was chosen, so that a different choice from the same page is a different request.
pub fn once(form_key: Uuid, chosen: &[&str]) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    chosen.hash(&mut h);
    format!("{form_key}-{:016x}", h.finish())
}

/// Tell the PAS that `page` is about to show the people in `ids`, so that its audit log says who looked (FR-277). Nobody
/// is shown before this has succeeded. A page that shows nobody records nothing.
pub async fn record_shown(page: &str, ids: &[Uuid]) -> Result<(), PasApiError> {
    let body = match ids {
        [] => return Ok(()),
        [one] => serde_json::json!({ "page": page, "person_id": one }),
        several => serde_json::json!({ "page": page, "returned": several.len() }),
    };
    post_envelope("/api/audit/reads", &body, None)
        .await
        .map(|_| ())
}

/// The text of a refusal: the PAS answers one as an RFC 9457 problem (FR-206).
fn problem_detail(body: serde_json::Value) -> String {
    serde_json::from_value::<axa::problem::Problem>(body)
        .ok()
        .and_then(|problem| problem.detail)
        .unwrap_or_else(|| "(no message)".to_string())
}

/// Shared helper: POST `body` to `path` on the PAS binary, unwrap the
/// `ApiResponse` envelope, and return the `data` field as a `Value` (so
/// the caller can deserialize into a typed struct).
async fn post_envelope<B: Serialize>(
    path: &str,
    body: &B,
    key: Option<&str>,
) -> Result<serde_json::Value, PasApiError> {
    let url = format!("{}{path}", base_url());
    let mut req = client()?
        .post(&url)
        .headers(super::request_id())
        .headers(super::acting::on_behalf_of());
    if let Some(key) = key {
        req = req.header("idempotency-key", key);
    }
    if let Some(token) = bearer_token() {
        req = req.bearer_auth(token);
    }
    let resp = req.json(body).send().await?;
    let status = resp.status();
    let raw = resp.text().await?;
    let payload: Option<serde_json::Value> = serde_json::from_str(&raw).ok();
    if !status.is_success() {
        let message = payload
            .map(problem_detail)
            .unwrap_or_else(|| "(no message)".to_string());
        return Err(PasApiError::Status {
            status: status.as_u16(),
            message,
        });
    }
    payload
        .and_then(|v| v.get("data").cloned())
        .ok_or(PasApiError::MalformedResponse)
}

#[derive(Debug, Serialize)]
pub struct AdmitRequest {
    pub person_id: Uuid,
    pub bed_id: Uuid,
    /// When it was, for an admission entered late; now when it is left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admitted_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Deserialize)]
pub struct AdmissionResult {
    pub admission: AdmissionStub,
    pub encounter: EncounterStub,
}

#[derive(Debug, Deserialize)]
pub struct AdmissionStub {
    pub id: Uuid,
    pub bed_id: Uuid,
    pub encounter_id: Uuid,
    pub admitted_at: jiff::Timestamp,
}

#[derive(Debug, Deserialize)]
pub struct EncounterStub {
    pub id: Uuid,
    pub person_id: Uuid,
}

/// `POST /api/admissions` on the PAS Axum binary.
pub async fn admit(req: &AdmitRequest, key: &str) -> Result<AdmissionResult, PasApiError> {
    let data = post_envelope("/api/admissions", req, Some(key)).await?;
    serde_json::from_value(data).map_err(|_| PasApiError::MalformedResponse)
}

#[derive(Debug, Serialize)]
pub struct BookSlotRequest {
    pub person_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct BookSlotResult {
    pub id: Uuid,
    pub person_id: Uuid,
    pub slot_id: Option<Uuid>,
    pub start_datetime: jiff::Timestamp,
    pub end_datetime: jiff::Timestamp,
    pub status: String,
}

/// `POST /api/slots/{slot_id}/book` on the PAS Axum binary.
pub async fn book_slot(
    slot_id: Uuid,
    req: &BookSlotRequest,
    key: &str,
) -> Result<BookSlotResult, PasApiError> {
    let data = post_envelope(&format!("/api/slots/{slot_id}/book"), req, Some(key)).await?;
    serde_json::from_value(data).map_err(|_| PasApiError::MalformedResponse)
}

/// `POST /api/letters/generate` on the PAS Axum binary.
pub async fn generate_letter(
    req: &GenerateLetterRequest,
    key: &str,
) -> Result<GeneratedLetter, PasApiError> {
    let data = post_envelope("/api/letters/generate", req, Some(key)).await?;
    serde_json::from_value(data).map_err(|_| PasApiError::MalformedResponse)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FR-206: the text of a refusal comes from the PAS's problem.
    #[test]
    fn a_refusal_is_read_from_the_problem() {
        let body = serde_json::json!({
            "type": "about:blank", "title": "Conflict", "status": 409,
            "detail": "that slot has gone", "code": "conflict",
        });
        assert_eq!(problem_detail(body), "that slot has gone");
    }

    #[test]
    fn an_answer_that_is_not_a_problem_still_says_so() {
        let not_a_problem = serde_json::json!({ "oops": true });
        assert_eq!(problem_detail(not_a_problem), "(no message)");
    }

    #[test]
    fn bearer_token_prefers_token_file_and_falls_back_to_env() {
        let dir = std::env::temp_dir().join(format!("pas-api-tok-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let file = dir.join("tok");
        std::fs::write(&file, "  from-file\n").expect("write");

        let prev_f = std::env::var("PAS_API_TOKEN_FILE").ok();
        let prev_t = std::env::var("PAS_API_TOKEN").ok();
        // SAFETY: unit test restores both env vars before returning.
        unsafe {
            std::env::set_var("PAS_API_TOKEN", "from-env");
            std::env::set_var("PAS_API_TOKEN_FILE", &file);
        }
        assert_eq!(bearer_token().as_deref(), Some("from-file"));

        std::fs::write(&file, "  \n").expect("write blank");
        assert_eq!(bearer_token(), None);

        // SAFETY: remove file var to exercise env fallback.
        unsafe { std::env::remove_var("PAS_API_TOKEN_FILE") };
        assert_eq!(bearer_token().as_deref(), Some("from-env"));

        // SAFETY: restore.
        unsafe {
            match prev_f {
                Some(v) => std::env::set_var("PAS_API_TOKEN_FILE", v),
                None => std::env::remove_var("PAS_API_TOKEN_FILE"),
            }
            match prev_t {
                Some(v) => std::env::set_var("PAS_API_TOKEN", v),
                None => std::env::remove_var("PAS_API_TOKEN"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
