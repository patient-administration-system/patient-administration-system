//! Event subscriptions (NEW-4): topic-based FHIR R5 Subscriptions for appointment and waiting-list changes,
//! delivered from the existing outbox with retries and signed webhooks.
//!
//! The outbox has one global publisher and marks a row done once, so each subscriber gets its own row in
//! `subscription_deliveries`, unique per subscriber and event. A pass of [`SubscriptionService::tick`] first
//! copies each new outbox event into a pending delivery for every active subscriber of its topic (events
//! from before the subscription began are not sent; `subscriptions.queued_to` says how far it has read), then posts
//! the due ones. A failure is retried after
//! `30 s x 2^(attempt - 1)`, at most an hour, until `PAS_OUTBOX_MAX_RETRIES` attempts (0 means no limit),
//! then the delivery is `failed` and stays for an administrator to see. All state is in the database, so a
//! restart loses nothing.
//!
//! What is sent: an R5 `subscription-notification` Bundle with a `SubscriptionStatus` and, for an
//! appointment event, the reference to the appointment (`id-only`: no patient data in the message). The
//! `X-PAS-Signature` header is `sha256=` plus the HMAC-SHA256 of the body, keyed by the environment variable
//! the subscription names (`PAS_SUB_SECRET_...`); a subscription naming a variable that is not set is not
//! sent to rather than sent unsigned. Redirects are not followed. The endpoint must be `https`, or `http` on
//! the machine itself.
//!
//! **Not built:** the handshake and heartbeat notifications, `query-event` and the R4 Backport (NEW-1),
//! `full-resource` content, filters, and a referral topic (referrals publish no outbox event yet, QUAL-35).
//! Private, link-local, metadata, and non-explicit loopback IP addresses are refused both at registration
//! and after DNS resolution before delivery. An event the global publisher dead-lettered before this pass
//! ran is not delivered.

use crate::db::sql::{Conn, Pool, Row, Stmt, Transact};
use std::net::IpAddr;
use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::config::env;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::row::RowExt;
use crate::streaming::WebhookEventPublisher;
use crate::{Error, Result};

pub use patient_administration_system_domain::subscriptions::*;

/// How long after its event was stamped a change may commit and still be told to subscribers.
const LATE_COMMIT_MINUTES: i32 = 15;

/// The SQL `LIKE` pattern that selects a topic's events.
fn pattern(topic: &str) -> &'static str {
    if topic == "appointment" {
        "Appointment%"
    } else {
        "Waitlist%"
    }
}

/// The addresses of `host`, or why nothing may be sent to it.
async fn resolve_checked(
    host: &str,
    port: u16,
    allow_loopback: bool,
) -> std::result::Result<Vec<std::net::SocketAddr>, String> {
    let addrs: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("could not resolve the endpoint host: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err("endpoint host resolved to no addresses".to_string());
    }
    if addrs.iter().any(|a| is_blocked_ip(a.ip(), allow_loopback)) {
        return Err(
            "endpoint resolved to a private, link-local or reserved IP address".to_string(),
        );
    }
    Ok(addrs)
}

/// The delivery client's name lookup. The check is on the very addresses it connects to, so a name that gives a public
/// address when it is checked and a private one a moment later is refused too (FND-51).
struct CheckedDns;

impl reqwest::dns::Resolve for CheckedDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let host = name.as_str();
            // The client puts its own port in.
            let addrs = resolve_checked(host, 0, is_explicit_loopback_host(Some(host))).await?;
            let addrs: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(addrs)
        })
    }
}

/// An endpoint a subscription may use: `https` to a non-private host, or `http` on the machine itself.
pub fn check_endpoint(endpoint: &str) -> Result<()> {
    let url = reqwest::Url::parse(endpoint)
        .map_err(|_| Error::validation("endpoint must be a full URL"))?;
    if endpoint.chars().count() > 500 {
        return Err(Error::validation("endpoint must be at most 500 characters"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Error::validation(
            "endpoint must not carry a user name or password",
        ));
    }
    let local = is_explicit_loopback_host(url.host_str());
    match url.scheme() {
        "https" => {}
        "http" if local => {}
        _ => {
            return Err(Error::validation(
                "endpoint must be https (http is allowed only for localhost)",
            ));
        }
    }
    let Some(raw_host) = url.host_str() else {
        return Err(Error::validation("endpoint must name a host"));
    };
    let bare_host = raw_host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare_host.parse::<IpAddr>()
        && is_blocked_ip(ip, local)
    {
        return Err(Error::validation(
            "endpoint must not target a private, link-local or reserved IP address",
        ));
    }
    Ok(())
}

/// Deliveries taken per subscription in one pass, so one subscriber with a long backlog (or a dead endpoint)
/// cannot keep the others waiting.
const PER_SUBSCRIPTION: i64 = 16;

pub struct SubscriptionService {
    db: Pool,
    /// `None` when the client with the timeout and no redirects could not be built: a delivery then fails with
    /// that reason, and is never sent through a client without them.
    client: Option<reqwest::Client>,
}

fn subscription_of(r: &Row) -> Result<Subscription> {
    Ok(Subscription {
        id: r.col("id")?,
        topic: r.col("topic")?,
        endpoint: r.col("endpoint")?,
        secret_env: r.col("secret_env")?,
        status: r.col::<String>("status")?.parse()?,
        created_by: r.col("created_by")?,
        created_at: r.col("created_at")?,
        ended_at: r.col("ended_at")?,
        pending: r.col("pending")?,
        delivered: r.col("delivered")?,
        failed: r.col("failed")?,
    })
}

const LIST_SQL: &str = "SELECT s.id, s.topic, s.endpoint, s.secret_env, s.status, s.created_by, s.created_at, \
        s.ended_at, \
        (SELECT count(*) FROM subscription_deliveries d WHERE d.subscription_id = s.id AND d.status = 'pending') AS pending, \
        (SELECT count(*) FROM subscription_deliveries d WHERE d.subscription_id = s.id AND d.status = 'delivered') AS delivered, \
        (SELECT count(*) FROM subscription_deliveries d WHERE d.subscription_id = s.id AND d.status = 'failed') AS failed \
     FROM subscriptions s";

impl SubscriptionService {
    pub fn new(db: Pool) -> Self {
        crate::tls::ensure_provider();
        // A timeout setting that is set and unusable leaves no client, so a delivery fails with a reason; the
        // server refuses to start on it before this is reached (RCA-IN-2, RCA-IN-4).
        let client = env::count::<u64>("PAS_WEBHOOK_TIMEOUT_SECS")
            .map_err(|e| tracing::error!("the subscription delivery timeout is unusable: {e}"))
            .ok()
            .and_then(|secs| {
                reqwest::Client::builder()
                    .timeout(Duration::from_secs(secs))
                    .redirect(reqwest::redirect::Policy::none())
                    .dns_resolver(CheckedDns)
                    .build()
                    .map_err(|e| {
                        tracing::error!("the subscription delivery client could not be built: {e}")
                    })
                    .ok()
            });
        Self { db, client }
    }

    /// Register a subscriber. `created_by` is the administrator, by name.
    pub async fn create(
        &self,
        topic: &str,
        endpoint: &str,
        secret_env: Option<&str>,
        created_by: &str,
        ctx: &UserContext,
    ) -> Result<Subscription> {
        if topic_url(topic).is_none() {
            return Err(Error::validation(format!(
                "topic must be one of {}",
                TOPICS.map(|(t, _)| t).join(", ")
            )));
        }
        check_endpoint(endpoint)?;
        let secret_env = secret_env.map(str::trim).filter(|s| !s.is_empty());
        if let Some(s) = secret_env {
            check_secret_env(s)?;
        }
        let by = crate::validation::named_person(
            created_by,
            "the administrator registering the subscription must be named",
        )?;
        let id = Uuid::new_v4();
        let txn = self.db.begin_txn().await?;
        txn.run(Stmt::new(
            "INSERT INTO subscriptions (id, topic, endpoint, secret_env, created_by, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
            // The application's clock, as for `outbox_events.at` that it is compared with.
            [
                id.into(),
                topic.into(),
                endpoint.into(),
                secret_env.into(),
                by.into(),
                Timestamp::now().into(),
            ],
        ))
        .await?;
        AuditLogRepository::log(
            &txn,
            "subscription",
            id,
            "create",
            None,
            Some(json!({ "topic": topic, "endpoint": endpoint, "secret_env": secret_env, "created_by": by })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        self.get(id).await
    }

    pub async fn get(&self, id: Uuid) -> Result<Subscription> {
        let row = self
            .db
            .one(Stmt::new(
                format!("{LIST_SQL} WHERE s.id = $1"),
                [id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("subscription {id}")))?;
        subscription_of(&row)
    }

    pub async fn list(&self) -> Result<Vec<Subscription>> {
        self.db
            .all(Stmt::text(format!(
                "{LIST_SQL} ORDER BY s.created_at, s.id"
            )))
            .await?
            .iter()
            .map(subscription_of)
            .collect()
    }

    /// Switch a subscription off. Deliveries not yet made are dropped from the queue (marked failed with the
    /// reason); the history stays.
    pub async fn end(&self, id: Uuid, ctx: &UserContext) -> Result<Subscription> {
        let txn = self.db.begin_txn().await?;
        let done = txn
            .run(Stmt::new("UPDATE subscriptions SET status = 'off', ended_at = now() WHERE id = $1 AND status = 'active'",
                [id.into()],
            ))
.await?;
        if done.rows_affected() == 0 {
            return Err(Error::not_found(format!("active subscription {id}")));
        }
        txn.run(Stmt::new("UPDATE subscription_deliveries SET status = 'failed', last_error = 'subscription ended' \
             WHERE subscription_id = $1 AND status = 'pending'",
            [id.into()],
        ))
.await?;
        AuditLogRepository::log(&txn, "subscription", id, "end", None, None, ctx).await?;
        txn.commit().await.map_err(Error::Database)?;
        self.get(id).await
    }

    /// One pass: queue new events for each active subscriber, then post the deliveries that are due.
    /// Returns how many were delivered.
    pub async fn tick(&self, now: Timestamp) -> Result<usize> {
        self.fan_out(now).await?;
        self.deliver_due(now).await
    }

    /// Queue the events since the last pass for each active subscriber, and remember how far this one read, so that a
    /// pass does not read the whole history (FND-42). An event is stamped before its change commits, so each pass reads
    /// [`LATE_COMMIT_MINUTES`] again; what is queued already is left alone.
    async fn fan_out(&self, now: Timestamp) -> Result<()> {
        // Not `now`, which a test may move: the events that this pass can see are stamped by the real clock.
        let read_to = Timestamp::now();
        self.db
            .in_txn::<_, ()>(|txn| {
                Box::pin(async move {
                    for topic in TOPICS.map(|(t, _)| t) {
                        txn.run(Stmt::new(
                            "INSERT INTO subscription_deliveries \
                               (id, subscription_id, outbox_event_id, event_type, payload, event_at, next_attempt_at) \
                             SELECT gen_random_uuid(), s.id, e.id, e.event_type, e.payload, e.at, $2 \
                             FROM subscriptions s JOIN outbox_events e ON e.event_type LIKE $3 \
                               AND e.at >= GREATEST(s.created_at, s.queued_to - make_interval(mins => $4)) \
                             WHERE s.status = 'active' AND s.topic = $1 \
                             ON CONFLICT (subscription_id, outbox_event_id) DO NOTHING",
                            [
                                topic.into(),
                                now.into(),
                                pattern(topic).into(),
                                LATE_COMMIT_MINUTES.into(),
                            ],
                        ))
                        .await?;
                    }
                    txn.run(Stmt::new(
                        "UPDATE subscriptions SET queued_to = $1 \
                         WHERE status = 'active' AND (queued_to IS NULL OR queued_to < $1)",
                        [read_to.into()],
                    ))
                    .await?;
                    Ok(())
                })
            })
            .await
    }

    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
    )]
    async fn deliver_due(&self, now: Timestamp) -> Result<usize> {
        let due = self
            .db
            .all(Stmt::new("SELECT * FROM ( \
                   SELECT d.id, d.subscription_id, d.event_type, d.payload, d.event_at, d.attempts, \
                          s.topic, s.endpoint, s.secret_env, \
                          (SELECT count(*) FROM subscription_deliveries x WHERE x.subscription_id = d.subscription_id \
                             AND (x.event_at, x.id) <= (d.event_at, d.id)) AS number, \
                          row_number() OVER (PARTITION BY d.subscription_id ORDER BY d.event_at, d.id) AS rn \
                   FROM subscription_deliveries d JOIN subscriptions s ON s.id = d.subscription_id \
                   WHERE d.status = 'pending' AND d.next_attempt_at <= $1 AND s.status = 'active') due \
                 WHERE rn <= $2 ORDER BY event_at, id LIMIT 256",
                [now.into(), PER_SUBSCRIPTION.into()],
            ))
.await?;
        let max: i32 = env::count("PAS_OUTBOX_MAX_RETRIES")?;
        let mut delivered: usize = 0;
        for r in &due {
            let id: Uuid = r.col("id")?;
            let attempts: i32 = r.col("attempts")?;
            let body = notification(
                r.col("subscription_id")?,
                &r.col::<String>("topic")?,
                &r.col::<String>("event_type")?,
                &r.col::<Value>("payload")?,
                r.col("event_at")?,
                r.col("number")?,
            );
            let result = self
                .post(
                    &r.col::<String>("endpoint")?,
                    r.col::<Option<String>>("secret_env")?.as_deref(),
                    id,
                    &r.col::<String>("event_type")?,
                    &body,
                )
                .await;
            match result {
                Ok(()) => {
                    // Delivered and, where the event names someone, disclosed under them, together (OEMR-3).
                    let payload: Value = r.col("payload")?;
                    let event_type: String = r.col("event_type")?;
                    let to = vec![format!(
                        "subscriber {}",
                        crate::disclosures::origin(&r.col::<String>("endpoint")?)
                    )];
                    self.db
                        .in_txn(|txn| {
                            Box::pin(async move {
                                txn.run(Stmt::new("UPDATE subscription_deliveries SET status = 'delivered', attempts = attempts + 1, \
                                       delivered_at = $2, last_error = NULL WHERE id = $1",
                                    [id.into(), now.into()],
                                ))
                                .await?;
                                crate::disclosures::record(txn, &payload, "subscription", &event_type, &to, id)
                                    .await?;
                                Ok(())
                            })
                        })
                        .await?;
                    delivered += 1;
                }
                Err(why) => {
                    let n = crate::arith::add("delivery attempts", attempts, 1_i32)?;
                    let give_up = max > 0_i32 && n >= max;
                    self.db
                        .run(Stmt::new("UPDATE subscription_deliveries SET attempts = $2, last_error = $3, status = $4, \
                               next_attempt_at = $5 WHERE id = $1",
                            [
                                id.into(),
                                n.into(),
                                why.chars().take(300).collect::<String>().into(),
                                (if give_up { "failed" } else { "pending" }).into(),
                                crate::time::plus(now, jiff::SignedDuration::from_secs(backoff_seconds(n)))?.into(),
                            ],
                        ))
.await?;
                    tracing::warn!(delivery = %id, attempt = n, "subscription delivery failed: {why}");
                }
            }
        }
        Ok(delivered)
    }

    /// POST one notification. The error text never includes the secret or the body.
    async fn post(
        &self,
        endpoint: &str,
        secret_env: Option<&str>,
        id: Uuid,
        event_type: &str,
        body: &Value,
    ) -> std::result::Result<(), String> {
        check_endpoint(endpoint).map_err(|e| e.to_string())?;
        // Resolve the destination host and refuse private, link-local, metadata, or DNS-rebound loopback IPs.
        let parsed =
            reqwest::Url::parse(endpoint).map_err(|_| "endpoint must be a full URL".to_string())?;
        let allow_loopback = is_explicit_loopback_host(parsed.host_str());
        let host = parsed
            .host_str()
            .ok_or_else(|| "endpoint must name a host".to_string())?;
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| "endpoint has no known port".to_string())?;
        let lookup_host = host.trim_start_matches('[').trim_end_matches(']');
        // Asked here for a reason that can be shown; asked again, by the client, for the address it connects to.
        resolve_checked(lookup_host, port, allow_loopback).await?;
        let bytes = serde_json::to_vec(body)
            .map_err(|_| "could not encode the notification".to_string())?;
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| "the delivery client could not be built; nothing is sent".to_string())?;
        let mut req = client
            .post(endpoint)
            .header("content-type", "application/fhir+json; fhirVersion=5.0")
            .header("x-pas-event-id", id.to_string())
            .header("x-pas-event-type", event_type);
        if let Some(name) = secret_env {
            let secret = env::secret(name)
                .map_err(|_| format!("the signing secret file for {name} could not be read"))?
                .ok_or_else(|| {
                    format!("the signing secret {name} is not set; not sent unsigned")
                })?;
            req = req
                .header(
                    "x-pas-signature",
                    WebhookEventPublisher::sign(secret.as_bytes(), &bytes),
                )
                .header(
                    "x-pas-signature-v1",
                    WebhookEventPublisher::sign_timed(
                        secret.as_bytes(),
                        jiff::Timestamp::now().as_second(),
                        &bytes,
                    ),
                );
        }
        let resp = req
            .body(bytes)
            .send()
            .await
            .map_err(|e| format!("could not reach the endpoint: {}", e.without_url()))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("the endpoint answered {}", resp.status()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FND-51: the check was on one lookup and the connection on another.
    #[tokio::test]
    async fn the_client_refuses_a_private_address_when_it_connects() {
        use reqwest::dns::Resolve;
        use std::str::FromStr;
        let lookup = |name: &str| CheckedDns.resolve(reqwest::dns::Name::from_str(name).unwrap());
        assert!(lookup("localhost").await.is_ok());
        // The same machine under a name that was not allowed.
        let refused = lookup("localhost.").await.err().map(|e| e.to_string());
        assert!(refused.is_some_and(|e| e.contains("private")));
    }

    #[test]
    fn an_endpoint_is_https_or_local_and_carries_no_password() {
        for ok in [
            "https://partner.example/hook",
            "http://localhost:9000/x",
            "http://127.0.0.1:1/x",
        ] {
            assert!(check_endpoint(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://partner.example/hook",
            "ftp://x",
            "nonsense",
            "https://user:pw@partner.example/",
            "file:///etc/passwd",
            "https://169.254.169.254/latest/meta-data/",
            "https://[::ffff:169.254.169.254]/latest/meta-data/",
            "https://10.0.0.1/hook",
            "https://172.16.0.1/hook",
            "https://192.168.1.1/hook",
            "https://100.64.0.1/hook",
            "https://0.0.0.0/hook",
            "https://[fe80::1]/hook",
            "https://[fc00::1]/hook",
            "https://[::]/hook",
            // A private address by way of NAT64 (FND-121).
            "https://[64:ff9b::a9fe:a9fe]/latest/meta-data/",
        ] {
            assert!(check_endpoint(bad).is_err(), "{bad}");
        }
        assert!(check_endpoint(&format!("https://example.org/{}", "a".repeat(500))).is_err());
    }
}
