//! Thin reqwest client wrapping the upstream `person-service` REST API.
//!
//! v0.2.0 frontend reads (patient list + detail pages, plus the
//! patient picker inputs on the admissions / appointments / letters
//! pages) no longer hit the local `patients` table (which was dropped
//! in PAS v0.44.0 Option C identity delegation). They proxy upstream
//! to `person-service` (`:5180` in dev) so identity stays single-sourced.

use std::sync::OnceLock;
use std::time::Duration;

use serde::Deserialize;
use uuid::Uuid;

const DEFAULT_BASE_URL: &str = "http://localhost:5180";
const DEFAULT_TIMEOUT_SECS: u64 = 10;

/// Base URL of the upstream person-service. Configurable via
/// `PERSON_SERVICE_URL` (matches the env var the PAS Axum binary uses
/// so a single-machine dev deploy can share one value).
pub fn base_url() -> String {
    std::env::var("PERSON_SERVICE_URL").unwrap_or_else(|_| DEFAULT_BASE_URL.to_string())
}

fn bearer_token() -> Option<String> {
    if let Ok(path) = std::env::var("PERSON_SERVICE_TOKEN_FILE") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return std::fs::read_to_string(trimmed)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
    }
    std::env::var("PERSON_SERVICE_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        super::ensure_tls_provider();
        reqwest::Client::builder()
            .timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS))
            .build()
            // Building only fails if the TLS backend cannot start; a default client still works.
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

#[derive(Debug, thiserror::Error)]
pub enum PersonApiError {
    #[error("person-service HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("person-service returned status {status}")]
    Status { status: u16 },
    #[error("person-service answered with something other than people")]
    MalformedResponse,
    /// The PAS could not record who was about to be shown the person, so nobody is shown (FND-94).
    #[error("the read could not be recorded: {0}")]
    NotRecorded(#[from] super::pas_api::PasApiError),
}

/// What person-service answered with: bare JSON, or in older releases the `data` of an envelope (FND-144).
fn answer(body: &str) -> Result<serde_json::Value, PersonApiError> {
    let mut value: serde_json::Value =
        serde_json::from_str(body).map_err(|_| PersonApiError::MalformedResponse)?;
    match value.get("success").and_then(serde_json::Value::as_bool) {
        None => Ok(value),
        Some(true) => value
            .get_mut("data")
            .map(serde_json::Value::take)
            .ok_or(PersonApiError::MalformedResponse),
        Some(false) => Err(PersonApiError::MalformedResponse),
    }
}

/// A list of people: `{ persons, total }`, or in older releases the list alone.
fn people(body: &str) -> Result<Vec<UpstreamPerson>, PersonApiError> {
    let mut value = answer(body)?;
    let list = match value.get_mut("persons") {
        Some(list) => list.take(),
        None => value,
    };
    serde_json::from_value(list).map_err(|_| PersonApiError::MalformedResponse)
}

#[derive(Debug, Deserialize, Clone)]
pub struct UpstreamPerson {
    pub id: Uuid,
    #[serde(default)]
    pub active: Option<bool>,
    #[serde(default)]
    pub name: Option<serde_json::Value>,
    #[serde(default)]
    pub names: Option<serde_json::Value>,
    /// Other names, among them the one a person goes by (FR-283).
    #[serde(default)]
    pub additional_names: Option<serde_json::Value>,
    #[serde(default)]
    pub gender: Option<String>,
    #[serde(default)]
    pub birth_date: Option<String>,
    #[serde(default)]
    pub deceased: Option<bool>,
    #[serde(default)]
    pub marital_status: Option<String>,
    #[serde(default)]
    pub identifiers: Option<serde_json::Value>,
    #[serde(default)]
    pub telecom: Option<serde_json::Value>,
    #[serde(default)]
    pub addresses: Option<serde_json::Value>,
}

/// `GET /api/persons?limit=N` — list active persons.
pub async fn list_persons(limit: u32) -> Result<Vec<UpstreamPerson>, PersonApiError> {
    let url = format!("{}/api/persons", base_url());
    let mut req = client()
        .get(&url)
        .headers(super::request_id())
        .query(&[("limit", limit.to_string())]);
    if let Some(token) = bearer_token() {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(PersonApiError::Status {
            status: status.as_u16(),
        });
    }
    people(&resp.text().await?)
}

/// `GET /api/persons/{id}` — fetch one person.
pub async fn get_person(id: Uuid) -> Result<Option<UpstreamPerson>, PersonApiError> {
    let url = format!("{}/api/persons/{id}", base_url());
    let mut req = client().get(&url).headers(super::request_id());
    if let Some(token) = bearer_token() {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await?;
    let status = resp.status();
    if status.as_u16() == 404 {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(PersonApiError::Status {
            status: status.as_u16(),
        });
    }
    let person = serde_json::from_value(answer(&resp.text().await?)?)
        .map_err(|_| PersonApiError::MalformedResponse)?;
    Ok(Some(person))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_defaults_when_env_unset() {
        // Best-effort: only assert when the env happens to be unset to
        // keep the test deterministic in dev shells that *do* set it.
        if std::env::var("PERSON_SERVICE_URL").is_err() {
            assert_eq!(base_url(), DEFAULT_BASE_URL);
        }
    }

    /// FND-144: the current answers of person-service, and those of older releases.
    #[test]
    fn people_are_read_from_each_shape_of_the_answer() {
        let one = serde_json::json!({ "id": Uuid::nil(), "gender": "female" });
        for body in [
            serde_json::json!([one]),
            serde_json::json!({ "persons": [one], "total": 1 }),
            serde_json::json!({ "success": true, "data": [one], "error": null }),
        ] {
            let read = people(&body.to_string()).expect("people");
            assert_eq!(read[0].gender.as_deref(), Some("female"), "{body}");
        }
        for body in [
            serde_json::json!({ "success": true, "data": one }),
            one.clone(),
        ] {
            assert_eq!(answer(&body.to_string()).expect("a person"), one);
        }
        for body in [r#"{"success":false,"data":[]}"#, r#"{"total":0}"#, "<html>"] {
            assert!(people(body).is_err(), "{body}");
        }
    }

    #[test]
    fn upstream_person_deserializes_minimal_object() {
        let v = serde_json::json!({ "id": Uuid::new_v4().to_string() });
        let p: UpstreamPerson = serde_json::from_value(v).expect("parse");
        assert!(p.active.is_none());
        assert!(p.identifiers.is_none());
    }

    #[test]
    fn upstream_person_deserializes_full_object() {
        let v = serde_json::json!({
            "id": Uuid::new_v4().to_string(),
            "active": true,
            "name": { "family": "Doe", "given": ["Jane"] },
            "gender": "female",
            "birth_date": "1990-01-15",
            "identifiers": [{ "value": "MRN-99" }]
        });
        let p: UpstreamPerson = serde_json::from_value(v).expect("parse");
        assert_eq!(p.active, Some(true));
        assert_eq!(p.gender.as_deref(), Some("female"));
    }

    #[test]
    fn bearer_token_prefers_token_file_over_env_and_ignores_blank_values() {
        let dir = std::env::temp_dir().join(format!("pas-fe-token-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let token_file = dir.join("tok");
        std::fs::write(&token_file, "  file-secret\n").expect("write");

        let prev_file = std::env::var("PERSON_SERVICE_TOKEN_FILE").ok();
        let prev_tok = std::env::var("PERSON_SERVICE_TOKEN").ok();
        // SAFETY: unit test restores both env vars before returning.
        unsafe {
            std::env::set_var("PERSON_SERVICE_TOKEN", "env-secret");
            std::env::set_var("PERSON_SERVICE_TOKEN_FILE", &token_file);
        }
        assert_eq!(bearer_token().as_deref(), Some("file-secret"));

        // Blank file yields None rather than falling back to env.
        std::fs::write(&token_file, "   \n").expect("write blank");
        assert_eq!(bearer_token(), None);

        // Unset file var falls back to PERSON_SERVICE_TOKEN.
        // SAFETY: unit test restores both env vars before returning.
        unsafe {
            std::env::remove_var("PERSON_SERVICE_TOKEN_FILE");
        }
        assert_eq!(bearer_token().as_deref(), Some("env-secret"));

        // SAFETY: restore original values.
        unsafe {
            match prev_file {
                Some(v) => std::env::set_var("PERSON_SERVICE_TOKEN_FILE", v),
                None => std::env::remove_var("PERSON_SERVICE_TOKEN_FILE"),
            }
            match prev_tok {
                Some(v) => std::env::set_var("PERSON_SERVICE_TOKEN", v),
                None => std::env::remove_var("PERSON_SERVICE_TOKEN"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
