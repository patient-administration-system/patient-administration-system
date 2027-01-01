//! Per-user authentication for the REST API (DTAC-4), built on the published
//! [`authentication-verifier`](https://crates.io/crates/authentication-verifier) crate.
//!
//! Until now the API trusted one shared bearer token, and recorded in the audit log whatever
//! `X-User-Id` the caller chose to send. That cannot say who cancelled an appointment. With this
//! module a caller presents a short-lived **PASETO v4.public** token; it is verified offline against
//! the authentication-service's published Ed25519 keys, and two things follow from the *verified*
//! claims:
//!
//! - **Who:** the audit user id is the token's `sub`. Any client-supplied `X-User-Id` is discarded.
//! - **What they may do:** the crate's ABAC [`Policy`] decides from the token's attributes (by
//!   default: `svc=true` anything, `access=admin` destructive and write, `access=write` write,
//!   otherwise read-only).
//!
//! A trusted *service* (token attribute `svc=true`), such as the UI's backend-for-frontend, may say
//! which person it is acting for with `X-On-Behalf-Of`. The audit id then reads
//! `svc:<service> for <person>`: the person is the service's assertion, but the service is
//! authenticated. Any other caller's `X-On-Behalf-Of` is ignored, so a user cannot impersonate.
//!
//! The same holds for where a request came from (NFR-44): a verified person's or carrier's `X-User-Ip` and
//! `X-User-Agent` are replaced with the connection's peer address and the request's own `User-Agent`, and
//! only a trusted service may name them for the person it acts for.
//!
//! # Modes (environment)
//!
//! | Configured | Behaviour |
//! |---|---|
//! | `PAS_PASETO_KEYS_URL` or `PAS_PASETO_KEYS_JSON` | A PASETO token is required. The shared `API_TOKEN` is **refused** unless `PAS_ALLOW_LEGACY_API_TOKEN=true`. |
//! | only `API_TOKEN` | The old behaviour: one shared token, identity unverified. |
//! | nothing | Trusted-caller mode, as before; the server logs a warning. |
//!
//! Message carriers posting replies to `/api/write-back/*` authenticate with their own signed credential
//! instead (`PAS_CARRIER_SECRETS`, see [`super::carrier_auth`]); they can POST to the three write-back endpoints and nothing else.
//!
//! `PAS_REQUIRE_AUTH=true` makes the server **refuse to start** unless per-user (PASETO) auth is
//! configured. Use it in every real deployment.
//!
//! `/api/health` is always open. `/api/upstream/*` (the signed merge webhooks) is exempt from the
//! bearer check in PASETO mode because those peers authenticate by HMAC signature, which their
//! handlers verify.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use authentication_verifier::{Action, Claims, Policy, ReloadableVerifier, Verifier};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::api::rest::carrier_auth::{self, Carriers};

/// A trusted service names the person it acts for with this header.
pub const ON_BEHALF_OF: &str = "x-on-behalf-of";
const USER_ID: &str = "x-user-id";
/// The address and the client the audit log records beside the user (NFR-44).
pub const USER_IP: &str = "x-user-ip";
/// See [`USER_IP`].
pub const USER_AGENT: &str = "x-user-agent";
/// The longest client description kept.
const MAX_USER_AGENT: usize = 300;
/// A trusted service (the UI's backend) names the role of the person it acts for, so the API can hold that
/// person to the role's limit too (FR-244). It can only narrow what the service may do, never widen it.
pub const ON_BEHALF_OF_ROLE: &str = "x-on-behalf-of-role";
/// The roles of the person a trusted service acts for, form-encoded: `role=booking&role=ward-4` (FND-185). They decide
/// only which shared views of the work queue that person sees; what the caller may do is its own token's.
pub const ON_BEHALF_OF_ROLES: &str = "x-on-behalf-of-roles";
/// The most roles read from [`ON_BEHALF_OF_ROLES`].
const MAX_ROLES: usize = 100;
const MAX_IDENTITY: usize = 200;

/// Where the settings come from. Pure data, so the rules are testable without the environment.
#[derive(Debug, Clone, Default)]
pub struct UserAuthConfig {
    pub keys_url: Option<String>,
    pub keys_json: Option<String>,
    pub issuer: String,
    pub audience: String,
    /// The old shared token (`API_TOKEN`).
    pub legacy_token: Option<String>,
    pub allow_legacy: bool,
    pub require_auth: bool,
    /// `PAS_CARRIER_SECRETS`: one signing secret per message carrier (PILOT-3).
    pub carrier_secrets: Option<String>,
}

impl UserAuthConfig {
    pub fn from_env(legacy_token: Option<String>) -> crate::Result<Self> {
        let get = crate::config::env::text;
        Ok(Self {
            keys_url: get("PAS_PASETO_KEYS_URL"),
            keys_json: get("PAS_PASETO_KEYS_JSON"),
            issuer: get("PAS_PASETO_ISSUER").unwrap_or_else(|| "authentication-service".into()),
            audience: get("PAS_PASETO_AUDIENCE")
                .unwrap_or_else(|| "patient-administration-system".into()),
            legacy_token,
            allow_legacy: crate::config::env::flag("PAS_ALLOW_LEGACY_API_TOKEN")?,
            require_auth: crate::config::env::flag("PAS_REQUIRE_AUTH")?,
            carrier_secrets: crate::config::env::secret("PAS_CARRIER_SECRETS")?,
        })
    }

    fn paseto_configured(&self) -> bool {
        self.keys_url.is_some() || self.keys_json.is_some()
    }
}

/// Who a request is from, once authenticated.
#[derive(Debug, Clone)]
pub enum Principal {
    /// The old shared token. Identity is whatever the caller said.
    Legacy,
    /// A verified token.
    Verified(Box<Claims>),
}

/// Lets a handler ask the question this layer asks of a path, for a resource the path does not name: a FHIR
/// Bundle carries its resources in the body, where the middleware cannot see them.
#[derive(Clone)]
pub struct RequestAuth {
    auth: Arc<UserAuth>,
    principal: Principal,
}

impl RequestAuth {
    /// The roles of the person who asks (TSC-7 shares saved views by role): those of a verified token, or, when it is a
    /// trusted service's and names the person it acts for, those the service says they have. None for any other caller.
    pub fn roles(&self, headers: &HeaderMap) -> Vec<String> {
        let Principal::Verified(claims) = &self.principal else {
            return Vec::new();
        };
        let acts_for = headers
            .get(ON_BEHALF_OF)
            .is_some_and(|v| !v.as_bytes().trim_ascii().is_empty());
        if !(is_service(claims) && acts_for) {
            return claims.roles.clone();
        }
        headers
            .get_all(ON_BEHALF_OF_ROLES)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|v| reqwest::Url::parse(&format!("http://roles/?{v}")).ok())
            .flat_map(|u| {
                u.query_pairs()
                    .filter(|(name, _)| name == "role")
                    .map(|(_, role)| role.into_owned())
                    .collect::<Vec<_>>()
            })
            .take(MAX_ROLES)
            .collect()
    }

    /// Would this caller be allowed to send this request directly?
    pub fn allows(&self, method: &Method, path: &str) -> bool {
        self.auth.authorize(&self.principal, method, path).is_ok()
    }

    #[cfg(test)]
    pub(crate) fn for_test(auth: Arc<UserAuth>, principal: Principal) -> Self {
        Self { auth, principal }
    }
}

/// Why a request was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum Denied {
    /// No usable credential: 401.
    Unauthenticated(&'static str),
    /// A valid credential the policy does not allow: 403.
    Forbidden(String),
}

pub struct UserAuth {
    paseto: Option<ReloadableVerifier>,
    policy: Policy,
    legacy: Option<String>,
    carriers: Carriers,
    keys_url: Option<String>,
    issuer: String,
    audience: String,
}

impl UserAuth {
    /// Decide the mode from the configuration. `Ok(None)` is trusted-caller mode. An `Err` is a
    /// configuration the server must not start with.
    pub async fn build(cfg: UserAuthConfig) -> Result<Option<Arc<UserAuth>>, String> {
        // Fetching the keys by URL builds a reqwest client inside authentication-verifier.
        crate::tls::ensure_provider();
        if cfg.require_auth && !cfg.paseto_configured() {
            return Err("PAS_REQUIRE_AUTH is set but per-user authentication is not configured: set \
                        PAS_PASETO_KEYS_URL (or PAS_PASETO_KEYS_JSON). A shared API_TOKEN alone does not \
                        say who acted."
                .into());
        }
        let paseto = if let Some(json) = &cfg.keys_json {
            let value: serde_json::Value = serde_json::from_str(json)
                .map_err(|e| format!("PAS_PASETO_KEYS_JSON is not JSON: {e}"))?;
            Some(
                Verifier::from_paseto_keys_value(&value, &cfg.issuer, &cfg.audience)
                    .map_err(|e| format!("PAS_PASETO_KEYS_JSON: {e}"))?,
            )
        } else if let Some(url) = &cfg.keys_url {
            match Verifier::from_paseto_keys_url(url, &cfg.issuer, &cfg.audience).await {
                Ok(v) => Some(v),
                Err(e) => {
                    // Fail closed but keep booting: an empty key set rejects every token, and the
                    // refresh task picks the keys up as soon as the auth service is reachable.
                    tracing::error!(target: "pas::auth", "could not fetch PASETO keys from {url}: {e}; rejecting all tokens until they load");
                    Some(
                        Verifier::from_paseto_keys_value(
                            &serde_json::json!({ "keys": [] }),
                            &cfg.issuer,
                            &cfg.audience,
                        )
                        .map_err(|e| e.to_string())?,
                    )
                }
            }
        } else {
            None
        };
        let carriers = match &cfg.carrier_secrets {
            Some(spec) => Carriers::parse(spec)?,
            None => Carriers::default(),
        };
        let legacy_allowed = paseto.is_none() || cfg.allow_legacy;
        let legacy = cfg
            .legacy_token
            .clone()
            .filter(|t| !t.is_empty() && legacy_allowed);
        if paseto.is_none() && legacy.is_none() {
            return Ok(None);
        }
        if paseto.is_some() && legacy.is_some() {
            tracing::warn!(target: "pas::auth", "PAS_ALLOW_LEGACY_API_TOKEN is on: the shared token is accepted alongside per-user tokens, and its callers are not individually identified");
        }
        Ok(Some(Arc::new(UserAuth {
            paseto: paseto.map(ReloadableVerifier::new),
            policy: Policy::default_policy(),
            legacy,
            carriers,
            keys_url: cfg.keys_url,
            issuer: cfg.issuer,
            audience: cfg.audience,
        })))
    }

    /// True when per-user (PASETO) authentication is on.
    pub fn is_per_user(&self) -> bool {
        self.paseto.is_some()
    }

    /// Replace the key set (key rotation). Keeps the current keys and returns the error if the new
    /// document is bad.
    pub fn reload_keys(&self, keys: &serde_json::Value) -> Result<usize, String> {
        let rv = self
            .paseto
            .as_ref()
            .ok_or("per-user authentication is not configured")?;
        let v = Verifier::from_paseto_keys_value(keys, &self.issuer, &self.audience)
            .map_err(|e| e.to_string())?;
        let n = v.key_count();
        rv.store(v);
        Ok(n)
    }

    /// Check the credential. Never logs or echoes the token.
    pub fn authenticate(&self, headers: &HeaderMap) -> Result<Principal, Denied> {
        let token = bearer(headers).ok_or(Denied::Unauthenticated("missing bearer token"))?;
        if let Some(rv) = &self.paseto {
            match rv.current().verify(token) {
                Ok(claims) => return Ok(Principal::Verified(Box::new(claims))),
                Err(e) => tracing::debug!(target: "pas::auth", "token refused: {e}"),
            }
        }
        if let Some(expected) = &self.legacy
            && constant_time_eq(token.as_bytes(), expected.as_bytes())
        {
            return Ok(Principal::Legacy);
        }
        Err(Denied::Unauthenticated("invalid or expired token"))
    }

    /// Decide whether the principal may make this request.
    pub fn authorize(
        &self,
        principal: &Principal,
        method: &Method,
        path: &str,
    ) -> Result<(), Denied> {
        match principal {
            // The shared token has always been all-or-nothing.
            Principal::Legacy => Ok(()),
            Principal::Verified(claims) => {
                // FR-244: an aggregates-only caller sees the anonymous, suppressed aggregates and nothing else,
                // whatever other attributes the token carries. Checked first, so no later rule can widen it.
                if is_aggregates_only(claims) {
                    return if aggregates_only_may(method, path) {
                        Ok(())
                    } else {
                        Err(Denied::Forbidden(
                            "an aggregates-only caller may read only the anonymous aggregate analytics"
                                .into(),
                        ))
                    };
                }
                // TSC-5: a credential that names its integration reaches only that integration's endpoints,
                // whatever else its attributes allow. Checked before the wider rules, so none of them can widen it.
                if let Some(reason) = integration_refusal(claims, method, path) {
                    return Err(Denied::Forbidden(reason));
                }
                if path.starts_with("/api/proxy/")
                    && !is_service(claims)
                    && !has_attr(claims, "access", "admin")
                {
                    return Err(Denied::Forbidden(
                        "acting on a patient's behalf via /api/proxy requires a trusted service or administrator credential".into(),
                    ));
                }
                if administrator_only(method, path)
                    && !is_service(claims)
                    && !has_attr(claims, "access", "admin")
                {
                    return Err(Denied::Forbidden(
                        "this is for the project administrator (a credential with access=admin)"
                            .into(),
                    ));
                }
                let d = self
                    .policy
                    .evaluate(claims, derive_action(method, path), &entity_of(path));
                if d.allowed {
                    Ok(())
                } else {
                    Err(Denied::Forbidden(d.reason))
                }
            }
        }
    }

    /// The paths that do not need a bearer token.
    fn is_open(&self, path: &str) -> bool {
        path == "/api/health" || (self.is_per_user() && path.starts_with("/api/upstream/"))
    }
}

/// The audit identity for a verified principal. A trusted service may name the person it acts for.
pub fn audit_identity(claims: &Claims, on_behalf_of: Option<&str>) -> String {
    let is_service = claims
        .attrs
        .get("svc")
        .is_some_and(|v| v.iter().any(|x| x == "true"));
    let who = match on_behalf_of.map(str::trim).filter(|s| !s.is_empty()) {
        Some(person) if is_service => format!("svc:{} for {}", claims.sub, person),
        _ => claims.sub.clone(),
    };
    who.chars()
        .filter(|c| !c.is_control())
        .take(MAX_IDENTITY)
        .collect()
}

/// `id` as a header can carry it: a letter outside ASCII, and the percent sign, are percent-encoded, so `Siân` is
/// recorded as `Si%C3%A2n` and no two people get one name (NFR-16).
fn header_text(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for b in id.bytes() {
        if b == b'%' || !(b' '..=b'~').contains(&b) {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(char::from(b));
        }
    }
    out
}

/// Where an authenticated request came from, as the audit log will record it (NFR-44).
///
/// A caller writes its own `X-User-Ip` and `X-User-Agent`, so for anyone but a trusted service they are
/// replaced: the address is the connection's peer (`peer`, none for a request with no connection, such as one
/// the MLLP listener hands on) and the client is the request's own `User-Agent`. A trusted service calls for
/// many people from one address, so it may name the person's address and client, as it names the person
/// (`X-On-Behalf-Of`); an address that is not an IP address is dropped, never stored.
fn set_origin(headers: &mut HeaderMap, peer: Option<IpAddr>, service: bool) {
    let said = |headers: &HeaderMap, name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let (ip, agent) = if service {
        (
            said(headers, USER_IP).and_then(|v| v.trim().parse::<IpAddr>().ok()),
            said(headers, USER_AGENT),
        )
    } else {
        (peer, said(headers, header::USER_AGENT.as_str()))
    };
    headers.remove(USER_IP);
    headers.remove(USER_AGENT);
    if let Some(v) = ip.and_then(|ip| HeaderValue::from_str(&ip.to_string()).ok()) {
        headers.insert(USER_IP, v);
    }
    let agent: Option<String> = agent
        .map(|a| {
            a.chars()
                .filter(|c| !c.is_control())
                .take(MAX_USER_AGENT)
                .collect()
        })
        .filter(|a: &String| !a.trim().is_empty());
    if let Some(v) = agent.and_then(|a| HeaderValue::from_str(&a).ok()) {
        headers.insert(USER_AGENT, v);
    }
}

/// `Authorization: Bearer <token>`; the scheme is case-insensitive (RFC 7235).
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = v.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()).then(|| token.trim())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn has_attr(claims: &Claims, key: &str, value: &str) -> bool {
    claims
        .attrs
        .get(key)
        .is_some_and(|v| v.iter().any(|x| x == value))
}

/// The token attribute and value of the aggregates-only role (FR-244): for application-wide auditing, reporting, regulatory and government compliance, and jurisdictional legal requirements.
pub const AGGREGATES_ONLY: (&str, &str) = ("role", "aggregates-only");

/// The only routes an aggregates-only caller may call, and only by GET (FR-244): the privacy-safe analytics feed
/// (CAP-11), where no identifier appears, a cell under `k` is withheld with secondary suppression, and each
/// query is charged to the caller's daily budget and audited. Reports that are free of identifiers but not
/// suppressed (clinic activity, follow-up delay, PIFU) are not on the list, because a small count can still
/// point at a person.
pub const AGGREGATES_ONLY_PATHS: [&str; 2] = [
    "/api/analytics/appointment-outcomes",
    "/api/analytics/refill-rates",
];

fn is_aggregates_only(claims: &Claims) -> bool {
    has_attr(claims, AGGREGATES_ONLY.0, AGGREGATES_ONLY.1)
}

/// Whether an aggregates-only caller may make this request (FR-244).
pub fn aggregates_only_may(method: &Method, path: &str) -> bool {
    *method == Method::GET && AGGREGATES_ONLY_PATHS.contains(&path.trim_end_matches('/'))
}

/// Whether a service says the person it acts for has the aggregates-only role (FR-244).
fn acts_for_aggregates_only(headers: &HeaderMap) -> bool {
    headers
        .get_all(ON_BEHALF_OF_ROLE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|r| r.trim() == AGGREGATES_ONLY.1)
}

/// The token attribute that limits a credential to named integrations (TSC-5).
pub const INTEGRATION: &str = "integration";

/// Every integration a credential may be limited to, and what it reaches (TSC-5). A token with
/// `integration=<name>` (the attribute may repeat) reaches only the union of its integrations' endpoints; a
/// name not in this list reaches nothing. A token with no `integration` attribute is not limited by this.
pub const INTEGRATIONS: &[(&str, &str)] = &[
    (
        "hl7v2",
        "POST /api/hl7/v2/*: HL7 v2 messages from an interface engine",
    ),
    (
        "fhir-read",
        "GET /fhir/* except the bulk export: FHIR reads and searches",
    ),
    (
        "fhir-bulk",
        "GET /fhir/$export, /fhir/$export-status/*, /fhir/$export-file/*: FHIR bulk export",
    ),
    (
        "reporting",
        "GET /api/reports/* and /api/analytics/*: reports and analytics",
    ),
    (
        "changes",
        "GET /api/appointments, /api/referrals, /api/waitlist, /api/rtt: the change polls (TSC-6)",
    ),
    (
        "audit-export",
        "GET /api/audit/export: the daily copy of the audit log (FR-252)",
    ),
];

/// Whether integration `name` reaches `method path`; `None` for a name that is not an integration.
pub fn integration_may(name: &str, method: &Method, path: &str) -> Option<bool> {
    let path = path.trim_end_matches('/');
    let get = *method == Method::GET;
    let bulk = path.starts_with("/fhir/$export");
    Some(match name {
        "hl7v2" => *method == Method::POST && path.starts_with("/api/hl7/v2/"),
        "fhir-read" => get && path.starts_with("/fhir/") && !bulk,
        "fhir-bulk" => get && bulk,
        "reporting" => {
            get && (path.starts_with("/api/reports/") || path.starts_with("/api/analytics/"))
        }
        "changes" => {
            get && matches!(
                path,
                "/api/appointments" | "/api/referrals" | "/api/waitlist" | "/api/rtt"
            )
        }
        "audit-export" => get && path == "/api/audit/export",
        _ => return None,
    })
}

/// Why a credential limited to its integrations may not make this request, or `None` when it may (or is not
/// limited).
fn integration_refusal(claims: &Claims, method: &Method, path: &str) -> Option<String> {
    let names = claims.attrs.get(INTEGRATION)?;
    if names
        .iter()
        .any(|n| integration_may(n.trim(), method, path) == Some(true))
    {
        return None;
    }
    let unknown: Vec<&str> = names
        .iter()
        .map(|n| n.trim())
        .filter(|n| integration_may(n, method, path).is_none())
        .collect();
    Some(if unknown.is_empty() {
        format!("this credential is for {} only", names.join(", "))
    } else {
        format!(
            "this credential names an integration the server does not know: {}",
            unknown.join(", ")
        )
    })
}

/// A trusted service (the UI's backend) vouches for the person it acts for, and checks their role itself.
fn is_service(claims: &Claims) -> bool {
    has_attr(claims, "svc", "true")
}

/// Setting or clearing a tolerance, acknowledging its alert (TOL-1), everything under `/api/admin` (metrics, the
/// outbox, event subscriptions, the messaging pause), FHIR `Subscription`, reading audit logs or bulk patient exports, and changing clinical/safety
/// governance gates (no-show reviews/rollout, urgent follow-up policies, virtual-ok approvals, deprivation lookup,
/// identity proofing writes) belong to the project administrator.
/// Reading tolerances and running the tolerance check stay open to any caller the policy lets in.
pub fn administrator_only(method: &Method, path: &str) -> bool {
    // A HEAD says whether the page is there and how long it is, so it is for whoever may GET it.
    let method = if *method == Method::HEAD {
        &Method::GET
    } else {
        method
    };
    let rest = path.trim_end_matches('/');
    let tolerance = rest
        .strip_prefix("/api/tolerances/")
        .is_some_and(|m| m != "status" && m != "evaluate");
    let ack = rest.starts_with("/api/tolerance-alerts/") && rest.ends_with("/acknowledge");
    // Everything under `/api/admin` (the operational numbers, the outbox and its dead letters, who is sent
    // notifications, the messaging pause), so that a route added later is not open until somebody lists it here
    // (FND-167).
    let admin = rest == "/api/admin" || rest.starts_with("/api/admin/");
    // The same subscribers, with the addresses they are told at, as FHIR shows them (NEW-4, FND-165).
    let subscriptions = rest == "/fhir/Subscription" || rest.starts_with("/fhir/Subscription/");
    // Holding a patient's records, and deciding to keep or dispose of them, reads included (FR-254).
    let retention = rest == "/api/record-holds"
        || rest.starts_with("/api/record-holds/")
        || rest.starts_with("/api/retention-dispositions")
        || (rest.starts_with("/api/patients/")
            && (rest.ends_with("/record-holds") || rest.ends_with("/retention-dispositions")));
    // Safety/governance gates and sensitive bulk/audit exports require administrator authority.
    let governance_write = matches!(*method, Method::POST | Method::PUT | Method::DELETE)
        && (rest == "/api/noshow/reviews"
            || rest.starts_with("/api/noshow/rollout/")
            || rest.starts_with("/api/follow-up-policies/")
            || rest.starts_with("/api/virtual-ok-services/")
            || rest == "/api/analytics/deprivation-lookup"
            || rest.starts_with("/api/identity-proofings/"));
    // A FHIR bulk export (OEMR-7) is the whole of a resource type: every route of it, a cancel included.
    let bulk = rest == "/fhir/$export"
        || rest.starts_with("/fhir/$export-status/")
        || rest.starts_with("/fhir/$export-file/");
    // A subject access export (OEMR-2) is everything held about one person, so it is an export too.
    let audit_or_export = *method == Method::GET
        && (rest == "/dashboard/audit"
            || rest.starts_with("/api/audit/")
            || rest.starts_with("/api/patients/export.")
            || (rest.starts_with("/api/patients/") && rest.ends_with("/subject-access")));
    (tolerance && matches!(*method, Method::PUT | Method::DELETE))
        || (ack && *method == Method::POST)
        || admin
        || subscriptions
        || retention
        || governance_write
        || audit_or_export
        || bulk
}

/// The policy action for a request: reads, writes, deletes, and the named destructive POSTs.
pub fn derive_action(method: &Method, path: &str) -> Action {
    match *method {
        Method::GET | Method::HEAD | Method::OPTIONS => Action::Read,
        Method::DELETE => Action::Delete,
        _ if path.contains("/import")
            || path.contains("/merge")
            || path.contains("/delete-patient")
            || path.contains("/dead-letters/") =>
        {
            Action::Destructive
        }
        _ => Action::Write,
    }
}

/// The entity a path addresses: `/api/appointments/1` is `appointments`, `/fhir/Patient/1` is `patient`.
/// `/fhir` itself names none; `POST /fhir` asks about each entry through [`RequestAuth`].
pub fn entity_of(path: &str) -> String {
    let mut parts = path.trim_start_matches('/').split('/');
    let first = parts.next().unwrap_or("");
    let seg = if matches!(first, "api" | "fhir") {
        parts.next().unwrap_or("")
    } else {
        first
    };
    seg.to_ascii_lowercase()
}

fn refuse(status: StatusCode, code: &str, message: &str) -> Response {
    crate::api::problem(status, code, message).into_response()
}

/// The middleware. Mount it with [`with_user_auth`].
pub async fn user_auth_middleware(
    State(auth): State<Arc<UserAuth>>,
    mut req: Request,
    next: Next,
) -> Response {
    use crate::observability::logged_route;
    let path = req.uri().path().to_string();
    if auth.is_open(&path) {
        return next.run(req).await;
    }
    // A carrier's signed reply (PILOT-3) is authenticated by its own HMAC credential, never by a bearer
    // token, and may reach the write-back API only.
    if req.headers().contains_key(carrier_auth::ID_HEADER) {
        // Only the three endpoints a carrier needs, and only by POST: a carrier must not read the
        // staff list of replies or touch anything else.
        if req.method() != Method::POST || !CARRIER_PATHS.contains(&path.as_str()) {
            return refuse(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "invalid or expired credentials",
            );
        }
        return carrier_request(&auth, req, next).await;
    }
    let principal = match auth.authenticate(req.headers()) {
        Ok(p) => p,
        Err(Denied::Unauthenticated(msg)) => {
            return refuse(StatusCode::UNAUTHORIZED, "unauthorized", msg);
        }
        Err(Denied::Forbidden(m)) => return refuse(StatusCode::FORBIDDEN, "forbidden", &m),
    };
    if let Err(Denied::Forbidden(reason)) = auth.authorize(&principal, req.method(), &path) {
        tracing::info!(target: "pas::auth", "refused {} {}: {reason}", req.method(), logged_route(req.extensions()));
        return refuse(
            StatusCode::FORBIDDEN,
            "forbidden",
            "your account is not permitted to do that",
        );
    }
    if let Principal::Verified(claims) = &principal
        && is_service(claims)
        && acts_for_aggregates_only(req.headers())
        && !aggregates_only_may(req.method(), &path)
    {
        tracing::info!(target: "pas::auth", "refused {} {}: the service acts for an aggregates-only person", req.method(), logged_route(req.extensions()));
        return refuse(
            StatusCode::FORBIDDEN,
            "forbidden",
            "your account is not permitted to do that",
        );
    }
    if let Principal::Verified(claims) = &principal {
        // The caller's own claim about who they are is discarded; the verified subject replaces it.
        let behalf = req
            .headers()
            .get(ON_BEHALF_OF)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
        let id = audit_identity(claims, behalf.as_deref());
        // Without this header the caller's own word would be taken, so a request that cannot have it goes no further.
        let Ok(v) = HeaderValue::from_str(&header_text(&id)) else {
            return refuse(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "invalid or expired credentials",
            );
        };
        req.headers_mut().insert(USER_ID, v);
        let peer = req.extensions().get::<IpAddr>().copied();
        set_origin(req.headers_mut(), peer, is_service(claims));
    }
    req.extensions_mut().insert(RequestAuth {
        auth: auth.clone(),
        principal,
    });
    next.run(req).await
}

/// The only endpoints a message carrier may call.
const CARRIER_PATHS: [&str; 6] = [
    "/api/write-back/replies",
    "/api/write-back/batch",
    "/api/write-back/texts",
    "/api/write-back/receipts",
    "/api/write-back/ivr/menu",
    "/api/write-back/ivr/press",
];

/// Largest body a carrier may send (a 1000-row CSV batch is well under this).
const MAX_CARRIER_BODY: usize = 2 * 1024 * 1024;

async fn carrier_request(auth: &UserAuth, req: Request, next: Next) -> Response {
    let (mut parts, body) = req.into_parts();
    let header = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let (Some(id), Some(ts), Some(sig)) = (
        header(carrier_auth::ID_HEADER),
        header(carrier_auth::TIMESTAMP_HEADER),
        header(carrier_auth::SIGNATURE_HEADER),
    ) else {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "invalid or expired credentials",
        );
    };
    let Ok(bytes) = axum::body::to_bytes(body, MAX_CARRIER_BODY).await else {
        return refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "request body too large",
        );
    };
    if let Err(e) = auth
        .carriers
        .verify(&id, &ts, &sig, &bytes, jiff::Timestamp::now().as_second())
    {
        // The reason is for the operator's log; the caller learns nothing about which part failed.
        tracing::warn!(target: "pas::auth", "carrier {id:?} refused: {e:?}");
        return refuse(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "invalid or expired credentials",
        );
    }
    parts.headers.remove(USER_ID);
    if let Ok(v) = HeaderValue::from_str(&format!("carrier:{id}")) {
        parts.headers.insert(USER_ID, v);
    }
    let peer = parts.extensions.get::<IpAddr>().copied();
    set_origin(&mut parts.headers, peer, false);
    next.run(Request::from_parts(parts, Body::from(bytes)))
        .await
}

/// Put the authentication layer on a router.
pub fn with_user_auth(router: axum::Router, auth: Arc<UserAuth>) -> axum::Router {
    router.layer(axum::middleware::from_fn_with_state(
        auth,
        user_auth_middleware,
    ))
}

/// Re-fetch the key set on a timer so a key rotation needs no restart. On a failed fetch the
/// current keys stay in force.
pub fn spawn_key_refresh(auth: Arc<UserAuth>, every: Duration) {
    let Some(url) = auth.keys_url.clone() else {
        return;
    };
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await; // the first tick is immediate; the keys were just loaded
        loop {
            tick.tick().await;
            match Verifier::from_paseto_keys_url(&url, &auth.issuer, &auth.audience).await {
                Ok(v) => {
                    if let Some(rv) = &auth.paseto {
                        rv.store(v);
                    }
                }
                Err(e) => {
                    tracing::warn!(target: "pas::auth", "key refresh failed, keeping the current keys: {e}");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each rule of [`administrator_only`] by itself, and beside it the nearest request that it leaves alone.
    #[test]
    fn what_is_for_the_administrator_and_what_is_next_to_it() {
        let (get, post, put, delete) = (Method::GET, Method::POST, Method::PUT, Method::DELETE);
        for (method, path) in [
            (&put, "/api/tolerances/overdue"),
            (&delete, "/api/tolerances/overdue"),
            (&post, "/api/tolerance-alerts/1/acknowledge"),
            (&get, "/api/admin/metrics"),
            (&Method::HEAD, "/api/admin/metrics/"),
            (&get, "/api/admin/jobs"),
            (&get, "/api/admin/subscriptions"),
            (&delete, "/api/admin/subscriptions/1"),
            (&get, "/api/admin/messaging/pause"),
            (&post, "/api/admin/metrics"),
            (&get, "/api/admin/outbox/dead-letters"),
            (&get, "/api/admin"),
            (&get, "/fhir/Subscription"),
            (&get, "/fhir/Subscription/1"),
            (&get, "/api/record-holds"),
            (&delete, "/api/record-holds/1"),
            (&get, "/api/retention-dispositions"),
            (&get, "/api/patients/1/record-holds"),
            (&post, "/api/patients/1/retention-dispositions"),
            (&post, "/api/noshow/reviews"),
            (&put, "/api/noshow/rollout/1"),
            (&put, "/api/follow-up-policies/urgent"),
            (&delete, "/api/virtual-ok-services/1"),
            (&post, "/api/analytics/deprivation-lookup"),
            (&post, "/api/identity-proofings/1/revoke"),
            (&get, "/fhir/$export"),
            (&delete, "/fhir/$export-status/1"),
            (&get, "/fhir/$export-file/1"),
            (&get, "/api/audit/export"),
            (&get, "/api/patients/export.csv"),
            (&get, "/api/patients/1/subject-access"),
        ] {
            assert!(administrator_only(method, path), "{method} {path}");
        }
        for (method, path) in [
            (&get, "/api/tolerances/overdue"),
            (&put, "/api/tolerances/status"),
            (&put, "/api/tolerances/evaluate"),
            (&get, "/api/tolerance-alerts/1/acknowledge"),
            (&post, "/api/tolerance-alerts/1"),
            (&post, "/api/work-items/1/acknowledge"),
            (&get, "/api/administrators"),
            (&get, "/fhir/SubscriptionTopic"),
            (&get, "/api/patients/1"),
            (&get, "/api/encounters/1/record-holds"),
            (&get, "/api/encounters/1/retention-dispositions"),
            (&get, "/api/noshow/reviews"),
            (&get, "/api/noshow/rollout/1"),
            (&get, "/api/follow-up-policies/urgent"),
            (&get, "/api/virtual-ok-services/1"),
            (&get, "/api/identity-proofings/1"),
            (&post, "/api/appointments"),
            (&get, "/fhir/Patient/1"),
            (&post, "/api/audit/export"),
            (&get, "/api/encounters/1/subject-access"),
        ] {
            assert!(!administrator_only(method, path), "{method} {path}");
        }
    }

    #[test]
    fn no_integration_reaches_what_another_one_is_for() {
        let own = [
            ("hl7v2", Method::POST, "/api/hl7/v2/admit"),
            ("fhir-read", Method::GET, "/fhir/Patient/1"),
            ("fhir-bulk", Method::GET, "/fhir/$export"),
            ("reporting", Method::GET, "/api/analytics/feed"),
            ("changes", Method::GET, "/api/waitlist"),
            ("audit-export", Method::GET, "/api/audit/export"),
        ];
        assert_eq!(own.len(), INTEGRATIONS.len());
        for (name, _) in INTEGRATIONS {
            for (whose, method, path) in &own {
                assert_eq!(
                    integration_may(name, method, path),
                    Some(name == whose),
                    "{name}: {method} {path}"
                );
                // The same place by a method that is not its own, and a place that is nobody's.
                for (method, path) in [(Method::DELETE, *path), (method.clone(), "/api/patients")] {
                    assert_eq!(
                        integration_may(name, &method, path),
                        Some(false),
                        "{name}: {method} {path}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_integration_reaches_its_own_endpoints_and_nothing_else() {
        let get = Method::GET;
        let post = Method::POST;
        assert_eq!(
            integration_may("hl7v2", &post, "/api/hl7/v2/admit"),
            Some(true)
        );
        assert_eq!(
            integration_may("hl7v2", &get, "/api/hl7/v2/admit"),
            Some(false)
        );
        assert_eq!(
            integration_may("hl7v2", &post, "/api/patients"),
            Some(false)
        );
        assert_eq!(
            integration_may("fhir-read", &get, "/fhir/Patient/1"),
            Some(true)
        );
        assert_eq!(
            integration_may("fhir-read", &get, "/fhir/$export"),
            Some(false)
        );
        assert_eq!(integration_may("fhir-read", &post, "/fhir"), Some(false));
        assert_eq!(
            integration_may("fhir-bulk", &get, "/fhir/$export-status/1"),
            Some(true)
        );
        assert_eq!(
            integration_may("reporting", &get, "/api/reports/clinic-activity"),
            Some(true)
        );
        assert_eq!(
            integration_may("reporting", &get, "/api/patients"),
            Some(false)
        );
        assert_eq!(integration_may("changes", &get, "/api/rtt"), Some(true));
        assert_eq!(integration_may("changes", &get, "/api/rtt/1"), Some(false));
        assert_eq!(
            integration_may("audit-export", &get, "/api/audit/export"),
            Some(true)
        );
        assert_eq!(
            integration_may("audit-export", &get, "/api/audit/balp"),
            Some(false)
        );
        assert_eq!(integration_may("everything", &get, "/api/patients"), None);
        for (name, _) in INTEGRATIONS {
            assert!(
                integration_may(name, &get, "/").is_some(),
                "{name} is listed but not decided"
            );
        }

        let limited = claims(&[
            ("svc", "true"),
            (INTEGRATION, "audit-export"),
            (INTEGRATION, "reporting"),
        ]);
        assert!(integration_refusal(&limited, &get, "/api/audit/export").is_none());
        assert!(integration_refusal(&limited, &get, "/api/reports/clinic-activity").is_none());
        let refused =
            integration_refusal(&limited, &Method::DELETE, "/api/appointments/1").unwrap();
        assert!(
            refused.contains("audit-export, reporting only"),
            "{refused}"
        );
        let unknown = claims(&[(INTEGRATION, "everything")]);
        assert!(
            integration_refusal(&unknown, &get, "/api/patients")
                .unwrap()
                .contains("does not know")
        );
        assert!(
            integration_refusal(&claims(&[("svc", "true")]), &Method::DELETE, "/api/x").is_none()
        );
    }

    fn claims(attrs: &[(&str, &str)]) -> Claims {
        let mut c = Claims {
            sub: "user-1".into(),
            email: String::new(),
            name: String::new(),
            iss: "i".into(),
            aud: "a".into(),
            exp: 0,
            iat: 0,
            nbf: None,
            sid: String::new(),
            scope: vec![],
            roles: vec![],
            attrs: Default::default(),
        };
        for (k, v) in attrs {
            c.attrs
                .entry((*k).to_string())
                .or_default()
                .push((*v).to_string());
        }
        c
    }

    #[test]
    fn test_actions_follow_the_method_with_destructive_named_posts() {
        assert_eq!(
            derive_action(&Method::GET, "/api/appointments"),
            Action::Read
        );
        assert_eq!(
            derive_action(&Method::POST, "/api/appointments/1/cancel"),
            Action::Write
        );
        assert_eq!(
            derive_action(&Method::PUT, "/api/letter-templates/1"),
            Action::Write
        );
        assert_eq!(
            derive_action(&Method::DELETE, "/api/standby/1"),
            Action::Delete
        );
        assert_eq!(
            derive_action(&Method::POST, "/api/patients/import"),
            Action::Destructive
        );
        assert_eq!(
            derive_action(&Method::POST, "/api/admin/outbox/dead-letters/1/replay"),
            Action::Destructive
        );
        assert_eq!(
            derive_action(&Method::POST, "/api/admin/outbox/dead-letters/1/skip"),
            Action::Destructive
        );
        assert_eq!(
            derive_action(&Method::POST, "/api/hl7/v2/delete-patient"),
            Action::Destructive
        );
    }

    #[test]
    fn an_aggregates_only_caller_may_read_only_the_suppressed_aggregates() {
        for p in AGGREGATES_ONLY_PATHS {
            assert!(aggregates_only_may(&Method::GET, p), "{p}");
            assert!(aggregates_only_may(&Method::GET, &format!("{p}/")), "{p}/");
            for m in [Method::POST, Method::PUT, Method::DELETE, Method::HEAD] {
                assert!(!aggregates_only_may(&m, p), "{m} {p}");
            }
        }
        for p in [
            "/api/patients",
            "/api/appointments",
            "/api/reports/clinic-activity",
            "/api/reports/follow-up-delay",
            "/api/noshow/fairness-audit",
            "/api/analytics/demographics/abc",
            "/api/analytics/appointment-outcomes/extra",
            "/api/audit/recent",
            "/fhir/Patient/1",
            "/fhir/$export",
        ] {
            assert!(!aggregates_only_may(&Method::GET, p), "{p}");
        }
        assert!(is_aggregates_only(&claims(&[("role", "aggregates-only")])));
        assert!(!is_aggregates_only(&claims(&[("access", "admin")])));
    }

    #[test]
    fn test_tolerances_and_their_alerts_are_for_the_administrator() {
        for (m, p) in [
            (Method::PUT, "/api/tolerances/bed_occupancy"),
            (Method::DELETE, "/api/tolerances/bed_occupancy"),
            (Method::POST, "/api/tolerance-alerts/abc/acknowledge"),
            (Method::GET, "/api/admin/metrics"),
            (Method::GET, "/api/admin/jobs"),
            (Method::GET, "/api/admin/outbox/unpublished"),
            (Method::GET, "/api/admin/messaging/pause"),
            (Method::PUT, "/api/admin/messaging/pause"),
            (Method::DELETE, "/api/admin/messaging/pause"),
            (Method::GET, "/api/admin/subscriptions"),
            (Method::POST, "/api/admin/subscriptions"),
            (Method::DELETE, "/api/admin/subscriptions/abc"),
            (Method::POST, "/api/noshow/reviews"),
            (Method::PUT, "/api/noshow/rollout/cardiology"),
            (Method::PUT, "/api/follow-up-policies/oncology"),
            (Method::DELETE, "/api/follow-up-policies/oncology"),
            (Method::PUT, "/api/virtual-ok-services/dermatology"),
            (Method::PUT, "/api/analytics/deprivation-lookup"),
            (Method::PUT, "/api/identity-proofings/user-1"),
            (Method::GET, "/api/audit/recent"),
            (Method::GET, "/api/audit/balp"),
            (Method::GET, "/api/audit/export"),
            (Method::GET, "/api/audit/actor"),
            (Method::GET, "/api/patients/export.csv"),
            (Method::GET, "/api/patients/abc/subject-access"),
            (Method::GET, "/fhir/$export"),
            (Method::GET, "/fhir/$export-status/abc"),
            (Method::DELETE, "/fhir/$export-status/abc"),
            (Method::GET, "/fhir/$export-file/abc/1"),
        ] {
            assert!(administrator_only(&m, p), "{m} {p}");
            // FND-49: a HEAD on the same page went through.
            if m == Method::GET {
                assert!(administrator_only(&Method::HEAD, p), "HEAD {p}");
            }
        }
        for (m, p) in [
            (Method::GET, "/api/tolerances"),
            (Method::GET, "/api/tolerances/status"),
            (Method::POST, "/api/tolerances/evaluate"),
            (Method::GET, "/api/tolerance-alerts"),
            (Method::PUT, "/api/letter-templates/1"),
            (Method::GET, "/api/patients/abc/export"),
        ] {
            assert!(!administrator_only(&m, p), "{m} {p}");
        }
        assert!(is_service(&claims(&[("svc", "true")])));
        assert!(!is_service(&claims(&[("access", "admin")])));
    }

    #[test]
    fn test_entity_is_the_first_segment_after_api_or_fhir() {
        assert_eq!(entity_of("/api/appointments/123"), "appointments");
        assert_eq!(entity_of("/fhir/Patient/9"), "patient");
        assert_eq!(entity_of("/api"), "");
        assert_eq!(entity_of("/swagger-ui/"), "swagger-ui");
    }

    #[test]
    fn test_bearer_scheme_is_case_insensitive_and_needs_a_token() {
        let h = |v: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::AUTHORIZATION, v.parse().unwrap());
            m
        };
        assert_eq!(bearer(&h("Bearer abc")), Some("abc"));
        assert_eq!(bearer(&h("bearer abc")), Some("abc"));
        assert_eq!(bearer(&h("BEARER  abc ")), Some("abc"));
        assert_eq!(bearer(&h("Basic abc")), None);
        assert_eq!(bearer(&h("Bearer ")), None);
        assert_eq!(bearer(&h("abc")), None);
        assert_eq!(bearer(&HeaderMap::new()), None);
    }

    #[test]
    fn test_constant_time_eq_is_exact() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secre"));
        assert!(!constant_time_eq(b"", b"x"));
        // Two differences that are the same must not cancel out: two letters changed places.
        assert!(!constant_time_eq(b"secret", b"sceret"));
    }

    /// TSC-7: a saved view is shared by role, so the roles are the verified token's and nobody else's.
    #[tokio::test]
    async fn the_roles_are_those_of_the_verified_token() {
        let auth = UserAuth::build(UserAuthConfig {
            legacy_token: Some("shared".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .unwrap();
        let mut c = claims(&[]);
        c.roles = vec!["booking".into(), "ward-4".into()];
        let person = RequestAuth::for_test(auth.clone(), Principal::Verified(Box::new(c)));
        let mut said = HeaderMap::new();
        said.insert(ON_BEHALF_OF_ROLES, HeaderValue::from_static("role=admin"));
        said.insert(ON_BEHALF_OF, HeaderValue::from_static("nurse-7"));
        assert_eq!(person.roles(&said), ["booking", "ward-4"], "not their word");
        // The shared token does not say who is calling, so it has no role.
        let shared = RequestAuth::for_test(auth.clone(), Principal::Legacy);
        assert!(shared.roles(&said).is_empty());
        // FND-185: the UI's server has a role of its own, and the person it acts for has others.
        let mut c = claims(&[("svc", "true")]);
        c.roles = vec!["service".into()];
        let service = RequestAuth::for_test(auth, Principal::Verified(Box::new(c)));
        said.insert(
            ON_BEHALF_OF_ROLES,
            HeaderValue::from_static("role=booking&role=Bwcio+%C3%A2%2C+1&other=x"),
        );
        assert_eq!(service.roles(&said), ["booking", "Bwcio â, 1"]);
        said.remove(ON_BEHALF_OF);
        assert_eq!(service.roles(&said), ["service"], "for nobody but itself");
    }

    #[test]
    fn test_only_a_service_may_name_the_person_it_acts_for() {
        let user = claims(&[("access", "write")]);
        let svc = claims(&[("svc", "true")]);
        assert_eq!(
            audit_identity(&user, Some("someone-else")),
            "user-1",
            "a user cannot impersonate"
        );
        assert_eq!(
            audit_identity(&svc, Some("nurse-7")),
            "svc:user-1 for nurse-7"
        );
        assert_eq!(audit_identity(&svc, None), "user-1");
        assert_eq!(audit_identity(&svc, Some("  ")), "user-1");
        let long = "x".repeat(500);
        assert_eq!(audit_identity(&svc, Some(&long)).len(), MAX_IDENTITY);
        assert!(
            !audit_identity(&svc, Some("a\nb")).contains('\n'),
            "control characters are dropped"
        );
    }

    #[tokio::test]
    async fn carrier_auth_rejects_missing_headers_oversize_body_and_bad_signature() {
        use axum::{Router, routing::post};
        use tower::ServiceExt as _;

        let auth = UserAuth::build(UserAuthConfig {
            legacy_token: Some("legacy-tok".into()),
            carrier_secrets: Some("twilio=super-secret-key-for-test".into()),
            ..Default::default()
        })
        .await
        .expect("build")
        .expect("some");
        let app = with_user_auth(
            Router::new().route("/api/write-back/texts", post(|| async { StatusCode::OK })),
            auth,
        );

        // Missing signature headers -> 401.
        let r1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/write-back/texts")
                    .header(carrier_auth::ID_HEADER, "twilio")
                    .body(Body::from("{}"))
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert_eq!(r1.status(), StatusCode::UNAUTHORIZED);

        // Two MiB is read, and refused for its signature. One byte more is not read: 413.
        for (size, status) in [
            (2_097_152, StatusCode::UNAUTHORIZED),
            (2_097_153, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let r2 = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/write-back/texts")
                        .header(carrier_auth::ID_HEADER, "twilio")
                        .header(carrier_auth::TIMESTAMP_HEADER, "1700000000")
                        .header(carrier_auth::SIGNATURE_HEADER, "deadbeef")
                        .body(Body::from("x".repeat(size)))
                        .expect("req"),
                )
                .await
                .expect("resp");
            assert_eq!(r2.status(), status, "{size} bytes");
        }

        // Bad signature -> 401.
        let r3 = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/write-back/texts")
                    .header(carrier_auth::ID_HEADER, "twilio")
                    .header(carrier_auth::TIMESTAMP_HEADER, "1700000000")
                    .header(carrier_auth::SIGNATURE_HEADER, "deadbeef")
                    .body(Body::from("{}"))
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert_eq!(r3.status(), StatusCode::UNAUTHORIZED);
    }
}
