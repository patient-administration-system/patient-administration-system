//! Part of [`super`]: http.

use super::*;
use crate::upstream::wire;

/// reqwest-backed [`PersonClient`] that speaks the upstream REST API.
pub struct HttpPersonClient {
    http: reqwest::Client,
    base_url: String,
    bearer: Option<String>,
}

impl HttpPersonClient {
    /// Build a new HTTP client.
    ///
    /// `base_url` is the upstream's root (e.g. `http://localhost:5180`),
    /// without trailing slash. `timeout` applies to the whole request.
    /// `bearer` is attached as `Authorization: Bearer <token>` when `Some`.
    pub fn new(base_url: String, timeout: Duration, bearer: Option<String>) -> Result<Self> {
        crate::tls::ensure_provider();
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| Error::upstream(format!("reqwest build: {e}")))?;
        let base_url = base_url.trim_end_matches('/').to_string();
        Ok(Self {
            http,
            base_url,
            bearer,
        })
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    /// Apply common headers (bearer auth + pass-through user identity) to
    /// every outbound request.
    pub(super) fn enrich(
        &self,
        mut rb: reqwest::RequestBuilder,
        ctx: &UserContext,
    ) -> reqwest::RequestBuilder {
        if let Some(token) = &self.bearer {
            rb = rb.bearer_auth(token);
        }
        if let Some(v) = &ctx.user_id {
            rb = rb.header("X-User-Id", v);
        }
        if let Some(v) = &ctx.user_ip {
            rb = rb.header("X-User-Ip", v);
        }
        if let Some(v) = &ctx.user_agent {
            rb = rb.header("X-User-Agent", v);
        }
        rb
    }
}

#[async_trait]
impl PersonClient for HttpPersonClient {
    async fn ping(&self) -> Result<()> {
        self.enrich(
            self.http.get(self.url("/api/health")),
            &UserContext::system(),
        )
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| Error::upstream(format!("person-service health: {e}")))?;
        Ok(())
    }

    async fn create(&self, person: PersonCreate, ctx: &UserContext) -> Result<Person> {
        let rb = self.enrich(
            self.http
                .post(self.url("/api/persons"))
                .json(&wire::outgoing(&person.fields)),
            ctx,
        );
        wire::one(rb).await
    }

    async fn get(&self, id: Uuid, ctx: &UserContext) -> Result<Person> {
        let rb = self.enrich(self.http.get(self.url(&format!("/api/persons/{id}"))), ctx);
        wire::one(rb).await
    }

    async fn update(&self, id: Uuid, person: PersonCreate, ctx: &UserContext) -> Result<Person> {
        let rb = self.enrich(
            self.http
                .put(self.url(&format!("/api/persons/{id}")))
                .json(&wire::outgoing(&person.fields)),
            ctx,
        );
        wire::one(rb).await
    }

    async fn delete(&self, id: Uuid, ctx: &UserContext) -> Result<()> {
        let rb = self.enrich(
            self.http.delete(self.url(&format!("/api/persons/{id}"))),
            ctx,
        );
        wire::done(rb).await
    }

    async fn search(&self, query: &str, limit: u32, ctx: &UserContext) -> Result<Vec<Person>> {
        let limit = ("limit", limit.to_string());
        // A search for nothing finds nobody there. Everyone is a list of its own.
        let request = if query.trim().is_empty() {
            self.http.get(self.url("/api/persons")).query(&[limit])
        } else {
            self.http
                .get(self.url("/api/persons/search"))
                .query(&[("q", query.to_string()), limit])
        };
        let rb = self.enrich(request, ctx);
        wire::list(rb, &["persons"]).await
    }

    async fn match_persons(
        &self,
        candidate: PersonCreate,
        ctx: &UserContext,
    ) -> Result<Vec<PersonMatch>> {
        let rb = self.enrich(
            self.http
                .post(self.url("/api/persons/match"))
                .json(&wire::outgoing(&candidate.fields)),
            ctx,
        );
        wire::list(rb, &["matches", "potential_matches"]).await
    }

    async fn check_duplicates(
        &self,
        candidate: PersonCreate,
        ctx: &UserContext,
    ) -> Result<Vec<PersonMatch>> {
        let rb = self.enrich(
            self.http
                .post(self.url("/api/persons/check-duplicates"))
                .json(&wire::outgoing(&candidate.fields)),
            ctx,
        );
        wire::list(rb, &["matches", "potential_matches"]).await
    }

    async fn merge(&self, source: Uuid, target: Uuid, ctx: &UserContext) -> Result<MergeOutcome> {
        let body = wire::merge_body("person", source, target);
        let rb = self.enrich(
            self.http.post(self.url("/api/persons/merge")).json(&body),
            ctx,
        );
        wire::merge(rb, source, target).await
    }

    async fn masked(&self, id: Uuid, ctx: &UserContext) -> Result<Person> {
        let rb = self.enrich(
            self.http
                .get(self.url(&format!("/api/persons/{id}/masked"))),
            ctx,
        );
        wire::one(rb).await
    }

    async fn export(&self, id: Uuid, ctx: &UserContext) -> Result<serde_json::Value> {
        let rb = self.enrich(
            self.http
                .get(self.url(&format!("/api/persons/{id}/export"))),
            ctx,
        );
        wire::as_sent(rb).await
    }

    async fn audit(
        &self,
        id: Uuid,
        limit: u32,
        ctx: &UserContext,
    ) -> Result<Vec<UpstreamAuditEntry>> {
        let rb = self.enrich(
            self.http
                .get(self.url(&format!("/api/persons/{id}/audit")))
                .query(&[("limit", &limit.to_string())]),
            ctx,
        );
        wire::audit(rb).await
    }

    async fn bulk_export(&self, format: &str, ctx: &UserContext) -> Result<(String, Vec<u8>)> {
        if !matches!(format, "json" | "xml" | "tsv" | "csv") {
            return Err(Error::validation(format!(
                "bulk_export: unsupported format {format:?} (expected json/xml/tsv/csv)"
            )));
        }
        let rb = self.enrich(
            self.http
                .get(self.url(&format!("/api/persons/export.{format}"))),
            ctx,
        );
        let resp = rb
            .send()
            .await
            .map_err(|e| crate::upstream::unreachable("transport", e))?;
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();
        let body = resp
            .bytes()
            .await
            .map_err(|e| crate::upstream::unreachable("read body", e))?
            .to_vec();
        if !status.is_success() {
            return Err(Error::upstream(format!(
                "bulk_export upstream returned {status}: {} bytes",
                body.len()
            )));
        }
        Ok((content_type, body))
    }

    async fn bulk_import(
        &self,
        content_type: &str,
        body: Vec<u8>,
        ctx: &UserContext,
    ) -> Result<serde_json::Value> {
        let rb = self.enrich(
            self.http
                .post(self.url("/api/persons/import"))
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body),
            ctx,
        );
        wire::as_sent(rb).await
    }
}
