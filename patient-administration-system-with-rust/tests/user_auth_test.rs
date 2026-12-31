//! DTAC-4: per-user authentication with the published `authentication-verifier` crate.
//! No database needed: the real middleware is mounted on a tiny router that echoes the identity the
//! handlers would put in the audit log.

use authentication_verifier::Claims;
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode},
    routing::{get, post},
};
use base64::Engine;
use ed25519_dalek::SigningKey;
use patient_administration_system::api::rest::user_auth::{
    RequestAuth, UserAuth, UserAuthConfig, with_user_auth,
};
use rusty_paseto::core::{Footer, Key, Paseto, PasetoAsymmetricPrivateKey, Payload, Public, V4};
use std::sync::Arc;
use tower::ServiceExt;

const ISSUER: &str = "authentication-service";
const AUDIENCE: &str = "patient-administration-system";
const KID: &str = "key-1";

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn keys_json(seed: u8, kid: &str) -> String {
    let x = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(key(seed).verifying_key().to_bytes());
    serde_json::json!({ "keys": [{ "kty": "OKP", "crv": "Ed25519", "use": "sig", "kid": kid, "x": x }] }).to_string()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

struct Tok {
    seed: u8,
    kid: &'static str,
    iss: &'static str,
    aud: &'static str,
    exp_in: i64,
    sub: String,
    attrs: Vec<(&'static str, &'static str)>,
    roles: Vec<String>,
}

impl Default for Tok {
    fn default() -> Self {
        Tok {
            seed: 1,
            kid: KID,
            iss: ISSUER,
            aud: AUDIENCE,
            exp_in: 300,
            sub: "11111111-1111-1111-1111-111111111111".into(),
            attrs: vec![],
            roles: vec![],
        }
    }
}

impl Tok {
    fn attr(mut self, k: &'static str, v: &'static str) -> Self {
        self.attrs.push((k, v));
        self
    }
    fn mint(&self) -> String {
        let mut attrs = std::collections::BTreeMap::<String, Vec<String>>::new();
        for (k, v) in &self.attrs {
            attrs.entry((*k).into()).or_default().push((*v).into());
        }
        let claims = Claims {
            sub: self.sub.clone(),
            email: "nurse@example.test".into(),
            name: "Nurse".into(),
            iss: self.iss.into(),
            aud: self.aud.into(),
            exp: now() + self.exp_in,
            iat: now(),
            nbf: None,
            sid: "22222222-2222-2222-2222-222222222222".into(),
            scope: vec![],
            roles: self.roles.clone(),
            attrs,
        };
        let kp = Key::<64>::from(key(self.seed).to_keypair_bytes());
        let private = PasetoAsymmetricPrivateKey::<V4, Public>::from(&kp);
        let footer = format!(r#"{{"kid":"{}"}}"#, self.kid);
        let mut b = Paseto::<V4, Public>::builder();
        let payload = serde_json::to_string(&claims).unwrap();
        b.set_payload(Payload::from(payload.as_str()));
        b.set_footer(Footer::from(footer.as_str()));
        b.try_sign(&private).unwrap()
    }
}

async fn echo(headers: HeaderMap) -> String {
    headers
        .get("x-user-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .to_string()
}

async fn echo_body(headers: HeaderMap, body: String) -> String {
    format!(
        "{}|{}",
        headers
            .get("x-user-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-"),
        body
    )
}

fn app(auth: Arc<UserAuth>) -> Router {
    let r = Router::new()
        .route("/api/echo", get(echo).post(echo).put(echo).delete(echo))
        .route("/api/health", get(echo))
        .route("/api/write-back/replies", post(echo_body))
        .route("/api/write-back/receipts", post(echo_body))
        .route("/api/write-back/ivr/menu", post(echo_body))
        .route("/api/write-back/ivr/press", post(echo_body))
        .route("/api/inbound-texts/open", get(echo))
        .route("/api/upstream/person-merged", post(echo))
        .route("/api/patients/import", post(echo))
        .route("/api/analytics/appointment-outcomes", get(echo).post(echo))
        .route("/api/analytics/refill-rates", get(echo))
        .route("/api/reports/clinic-activity", get(echo))
        .route("/api/patients", get(echo))
        .route("/fhir/Patient/1", get(echo))
        .route("/api/hl7/v2/admit", post(echo))
        .route("/api/audit/export", get(echo));
    with_user_auth(r, auth)
}

fn cfg() -> UserAuthConfig {
    UserAuthConfig {
        keys_json: Some(keys_json(1, KID)),
        issuer: ISSUER.into(),
        audience: AUDIENCE.into(),
        ..Default::default()
    }
}

async fn per_user() -> Arc<UserAuth> {
    UserAuth::build(cfg()).await.unwrap().unwrap()
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    extra: &[(&str, &str)],
) -> (StatusCode, String) {
    let mut b = Request::builder().method(method).uri(path);
    if let Some(t) = bearer {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    let r = app
        .clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let st = r.status();
    let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
    (st, String::from_utf8_lossy(&body).to_string())
}

#[tokio::test]
async fn every_kind_of_bad_token_is_refused_with_401_and_none_is_echoed_back() {
    let app = app(per_user().await);
    let good = Tok::default().mint();
    assert_eq!(
        call(&app, "GET", "/api/echo", Some(&good), &[]).await.0,
        StatusCode::OK,
        "control: a good token works"
    );

    let cases: Vec<(&str, Option<String>)> = vec![
        ("no token", None),
        ("garbage", Some("not-a-token".into())),
        (
            "a JWT-looking string",
            Some("eyJhbGciOiJSUzI1NiJ9.e30.sig".into()),
        ),
        (
            "expired",
            Some(
                Tok {
                    exp_in: -120,
                    ..Default::default()
                }
                .mint(),
            ),
        ),
        (
            "wrong audience",
            Some(
                Tok {
                    aud: "some-other-service",
                    ..Default::default()
                }
                .mint(),
            ),
        ),
        (
            "wrong issuer",
            Some(
                Tok {
                    iss: "evil-auth",
                    ..Default::default()
                }
                .mint(),
            ),
        ),
        (
            "signed by another key",
            Some(
                Tok {
                    seed: 9,
                    ..Default::default()
                }
                .mint(),
            ),
        ),
        (
            "unknown kid",
            Some(
                Tok {
                    kid: "other-key",
                    ..Default::default()
                }
                .mint(),
            ),
        ),
    ];
    for (name, token) in cases {
        let (st, body) = call(&app, "GET", "/api/echo", token.as_deref(), &[]).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{name}");
        if let Some(t) = token {
            assert!(
                !body.contains(&t),
                "{name}: the token must never be echoed in an error"
            );
        }
    }
}

/// TSC-5: a service credential that names its integration is refused outside it, even with `svc=true`.
#[tokio::test]
async fn a_credential_for_one_integration_is_refused_outside_it() {
    let app = app(per_user().await);
    let audit = Tok::default()
        .attr("svc", "true")
        .attr("integration", "audit-export")
        .mint();
    let hl7 = Tok::default()
        .attr("svc", "true")
        .attr("integration", "hl7v2")
        .mint();
    let unknown = Tok::default()
        .attr("svc", "true")
        .attr("integration", "anything")
        .mint();
    let unlimited = Tok::default().attr("svc", "true").mint();
    for (token, method, path, want) in [
        (&audit, "GET", "/api/audit/export", StatusCode::OK),
        (&audit, "GET", "/api/patients", StatusCode::FORBIDDEN),
        (&audit, "POST", "/api/hl7/v2/admit", StatusCode::FORBIDDEN),
        (&audit, "DELETE", "/api/echo", StatusCode::FORBIDDEN),
        (&hl7, "POST", "/api/hl7/v2/admit", StatusCode::OK),
        (&hl7, "GET", "/fhir/Patient/1", StatusCode::FORBIDDEN),
        (&hl7, "GET", "/api/audit/export", StatusCode::FORBIDDEN),
        (&unknown, "GET", "/api/patients", StatusCode::FORBIDDEN),
        // Without the attribute a service may do what it could before.
        (&unlimited, "GET", "/api/audit/export", StatusCode::OK),
        (&unlimited, "DELETE", "/api/echo", StatusCode::OK),
    ] {
        assert_eq!(
            call(&app, method, path, Some(token), &[]).await.0,
            want,
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn the_policy_decides_from_the_tokens_attributes() {
    let app = app(per_user().await);
    let none = Tok::default().mint();
    let write = Tok::default().attr("access", "write").mint();
    let admin = Tok::default().attr("access", "admin").mint();
    let svc = Tok::default().attr("svc", "true").mint();

    // No attributes: read-only.
    assert_eq!(
        call(&app, "GET", "/api/echo", Some(&none), &[]).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "POST", "/api/echo", Some(&none), &[]).await.0,
        StatusCode::FORBIDDEN
    );
    // access=write: may write, may not delete or do destructive things.
    assert_eq!(
        call(&app, "POST", "/api/echo", Some(&write), &[]).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "PUT", "/api/echo", Some(&write), &[]).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "DELETE", "/api/echo", Some(&write), &[]).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&app, "POST", "/api/patients/import", Some(&write), &[])
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    // access=admin: everything destructive too.
    assert_eq!(
        call(&app, "DELETE", "/api/echo", Some(&admin), &[]).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "POST", "/api/patients/import", Some(&admin), &[])
            .await
            .0,
        StatusCode::OK
    );
    // A service peer.
    assert_eq!(
        call(&app, "DELETE", "/api/echo", Some(&svc), &[]).await.0,
        StatusCode::OK
    );
    // A refusal says so without leaking the rule.
    let (_, body) = call(&app, "POST", "/api/echo", Some(&none), &[]).await;
    assert!(
        body.contains("forbidden") && !body.contains("rule"),
        "{body}"
    );
}

#[tokio::test]
async fn an_aggregates_only_caller_reads_only_the_anonymous_aggregates_whatever_else_the_token_says()
 {
    // FR-244. Even with admin and service attributes on the same token, the aggregates-only limit holds.
    let app = app(per_user().await);
    let plain = Tok::default().attr("role", "aggregates-only").mint();
    let loaded = Tok::default()
        .attr("role", "aggregates-only")
        .attr("access", "admin")
        .attr("svc", "true")
        .mint();
    for t in [&plain, &loaded] {
        for p in [
            "/api/analytics/appointment-outcomes?group_by=outcome",
            "/api/analytics/refill-rates",
        ] {
            assert_eq!(
                call(&app, "GET", p, Some(t), &[]).await.0,
                StatusCode::OK,
                "{p}"
            );
        }
        for (m, p) in [
            ("GET", "/api/echo"),
            ("GET", "/api/patients"),
            ("GET", "/api/reports/clinic-activity"),
            ("GET", "/fhir/Patient/1"),
            ("POST", "/api/analytics/appointment-outcomes"),
            ("POST", "/api/echo"),
            ("DELETE", "/api/echo"),
            ("POST", "/api/patients/import"),
        ] {
            let (st, body) = call(&app, m, p, Some(t), &[]).await;
            assert_eq!(st, StatusCode::FORBIDDEN, "{m} {p}");
            assert!(
                !body.contains("aggregates"),
                "the refusal names no rule: {body}"
            );
        }
    }
    // The UI's backend is a trusted service; when it says the person it acts for is aggregates-only, the
    // API holds that person to the same limit, though the service itself could read anything.
    let svc = Tok::default().attr("svc", "true").mint();
    let role = [
        ("x-on-behalf-of", "kc-inspector"),
        ("x-on-behalf-of-role", "aggregates-only"),
    ];
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/analytics/refill-rates",
            Some(&svc),
            &role
        )
        .await
        .0,
        StatusCode::OK
    );
    for (m, p) in [
        ("GET", "/api/patients"),
        ("GET", "/fhir/Patient/1"),
        ("POST", "/api/echo"),
    ] {
        assert_eq!(
            call(&app, m, p, Some(&svc), &role).await.0,
            StatusCode::FORBIDDEN,
            "{m} {p}"
        );
    }
    assert_eq!(
        call(&app, "GET", "/api/patients", Some(&svc), &[]).await.0,
        StatusCode::OK
    );
    // Without the role, the same token reads as before.
    let staff = Tok::default().mint();
    assert_eq!(
        call(&app, "GET", "/api/patients", Some(&staff), &[])
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_audit_identity_is_the_verified_subject_and_a_forged_header_is_discarded() {
    let app = app(per_user().await);
    let t = Tok::default().attr("access", "write").mint();
    let (_, id) = call(
        &app,
        "POST",
        "/api/echo",
        Some(&t),
        &[("x-user-id", "ceo-who-did-nothing")],
    )
    .await;
    assert_eq!(
        id, "11111111-1111-1111-1111-111111111111",
        "the forged X-User-Id never reaches the handler"
    );
    let (_, id) = call(&app, "POST", "/api/echo", Some(&t), &[]).await;
    assert_eq!(id, "11111111-1111-1111-1111-111111111111");
}

/// FND-48: a subject that no header can carry was dropped, and the caller's own X-On-Behalf-Of was taken in its place.
#[tokio::test]
async fn a_subject_outside_ascii_is_still_the_audit_identity() {
    let app = app(per_user().await);
    for (sub, want) in [
        ("Siân", "Si%C3%A2n"),
        ("100%", "100%25"),
        ("a\u{7f}b", "ab"),
    ] {
        let token = Tok {
            sub: sub.into(),
            ..Tok::default()
        }
        .attr("access", "write")
        .mint();
        let forged = [("x-on-behalf-of", "ceo"), ("x-user-id", "ceo")];
        let (_, id) = call(&app, "POST", "/api/echo", Some(&token), &forged).await;
        assert_eq!(id, want, "{sub}");
    }
}

#[tokio::test]
async fn only_an_authenticated_service_can_name_the_person_it_acts_for() {
    let app = app(per_user().await);
    let svc = Tok::default().attr("svc", "true").mint();
    let user = Tok::default().attr("access", "write").mint();
    let (_, id) = call(
        &app,
        "POST",
        "/api/echo",
        Some(&svc),
        &[("x-on-behalf-of", "dr-patel")],
    )
    .await;
    assert_eq!(id, "svc:11111111-1111-1111-1111-111111111111 for dr-patel");
    let (_, id) = call(
        &app,
        "POST",
        "/api/echo",
        Some(&user),
        &[("x-on-behalf-of", "dr-patel")],
    )
    .await;
    assert_eq!(
        id, "11111111-1111-1111-1111-111111111111",
        "a user cannot impersonate"
    );
}

#[tokio::test]
async fn health_is_open_and_webhooks_are_open_only_in_per_user_mode() {
    let app = app(per_user().await);
    assert_eq!(
        call(&app, "GET", "/api/health", None, &[]).await.0,
        StatusCode::OK
    );
    // Merge webhooks authenticate by HMAC in their own handler, so the bearer check steps aside.
    assert_eq!(
        call(&app, "POST", "/api/upstream/person-merged", None, &[])
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/api/echo", None, &[]).await.0,
        StatusCode::UNAUTHORIZED
    );

    // In the old shared-token mode the webhooks still needed the token, as before.
    let legacy = UserAuth::build(UserAuthConfig {
        legacy_token: Some("s3cret".into()),
        issuer: ISSUER.into(),
        audience: AUDIENCE.into(),
        ..Default::default()
    })
    .await
    .unwrap()
    .unwrap();
    let app = self::app(legacy);
    assert_eq!(
        call(&app, "POST", "/api/upstream/person-merged", None, &[])
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn the_shared_token_is_refused_in_per_user_mode_unless_explicitly_allowed() {
    let strict = UserAuth::build(UserAuthConfig {
        legacy_token: Some("s3cret".into()),
        ..cfg()
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        call(&app(strict), "GET", "/api/echo", Some("s3cret"), &[])
            .await
            .0,
        StatusCode::UNAUTHORIZED,
        "the shared token no longer works"
    );

    let lenient = UserAuth::build(UserAuthConfig {
        legacy_token: Some("s3cret".into()),
        allow_legacy: true,
        ..cfg()
    })
    .await
    .unwrap()
    .unwrap();
    let app = app(lenient);
    assert_eq!(
        call(&app, "DELETE", "/api/echo", Some("s3cret"), &[])
            .await
            .0,
        StatusCode::OK,
        "explicitly allowed, and all-or-nothing as ever"
    );
    assert_eq!(
        call(&app, "GET", "/api/echo", Some("s3cret-"), &[]).await.0,
        StatusCode::UNAUTHORIZED,
        "close is not equal"
    );
    let t = Tok::default().mint();
    assert_eq!(
        call(&app, "GET", "/api/echo", Some(&t), &[]).await.0,
        StatusCode::OK,
        "per-user tokens still work alongside"
    );
}

#[tokio::test]
async fn the_old_shared_token_mode_still_works_when_nothing_else_is_configured() {
    let auth = UserAuth::build(UserAuthConfig {
        legacy_token: Some("s3cret".into()),
        ..Default::default()
    })
    .await
    .unwrap()
    .unwrap();
    assert!(!auth.is_per_user());
    let app = app(auth);
    assert_eq!(
        call(&app, "GET", "/api/echo", Some("s3cret"), &[]).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/api/echo", Some("wrong"), &[]).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "GET", "/api/echo", None, &[]).await.0,
        StatusCode::UNAUTHORIZED
    );
    // Its identity is, as ever, whatever the caller said: that is exactly why this mode is weaker.
    let (_, id) = call(
        &app,
        "GET",
        "/api/echo",
        Some("s3cret"),
        &[("x-user-id", "claimed")],
    )
    .await;
    assert_eq!(id, "claimed");
}

#[tokio::test]
async fn startup_refuses_unsafe_configurations_and_allows_trusted_caller_mode_only_when_not_required()
 {
    // Nothing configured: trusted-caller mode, allowed.
    assert!(
        UserAuth::build(UserAuthConfig {
            issuer: ISSUER.into(),
            audience: AUDIENCE.into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .is_none()
    );
    // Required but nothing configured, or only the shared token: refuse to start.
    let e = UserAuth::build(UserAuthConfig {
        require_auth: true,
        ..Default::default()
    })
    .await
    .err()
    .expect("must refuse");
    assert!(e.contains("PAS_REQUIRE_AUTH"), "{e}");
    assert!(
        UserAuth::build(UserAuthConfig {
            require_auth: true,
            legacy_token: Some("x".into()),
            ..Default::default()
        })
        .await
        .is_err(),
        "a shared token does not say who acted"
    );
    // Required and configured: fine.
    assert!(
        UserAuth::build(UserAuthConfig {
            require_auth: true,
            ..cfg()
        })
        .await
        .unwrap()
        .is_some()
    );
    // A key document that is not valid is a startup error, not a silent open door.
    assert!(
        UserAuth::build(UserAuthConfig {
            keys_json: Some("not json".into()),
            ..cfg()
        })
        .await
        .is_err()
    );
    assert!(
        UserAuth::build(UserAuthConfig {
            keys_json: Some(r#"{"nokeys":true}"#.into()),
            ..cfg()
        })
        .await
        .is_err()
    );
}

#[tokio::test]
async fn rotating_the_keys_takes_effect_without_a_restart_and_a_bad_document_changes_nothing() {
    let auth = per_user().await;
    let old = Tok::default().mint();
    let new = Tok {
        seed: 2,
        kid: "key-2",
        ..Default::default()
    }
    .mint();
    let app = app(auth.clone());
    assert_eq!(
        call(&app, "GET", "/api/echo", Some(&old), &[]).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/api/echo", Some(&new), &[]).await.0,
        StatusCode::UNAUTHORIZED,
        "not yet published"
    );

    assert!(
        auth.reload_keys(&serde_json::json!({ "nokeys": true }))
            .is_err()
    );
    assert_eq!(
        call(&app, "GET", "/api/echo", Some(&old), &[]).await.0,
        StatusCode::OK,
        "a bad document leaves the current keys in force"
    );

    let doc: serde_json::Value = serde_json::from_str(&keys_json(2, "key-2")).unwrap();
    assert_eq!(auth.reload_keys(&doc).unwrap(), 1);
    assert_eq!(
        call(&app, "GET", "/api/echo", Some(&new), &[]).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/api/echo", Some(&old), &[]).await.0,
        StatusCode::UNAUTHORIZED,
        "the retired key no longer verifies"
    );
}

const SECRET: &str = "carrier-secret-0123456789";

async fn carrier_app() -> Router {
    let auth = UserAuth::build(UserAuthConfig {
        carrier_secrets: Some(format!("twilio={SECRET},wa=other-secret-0123456789")),
        ..cfg()
    })
    .await
    .unwrap()
    .unwrap();
    app(auth)
}

async fn carrier_post(
    app: &Router,
    path: &str,
    id: &str,
    ts: i64,
    sig: &str,
    body: &str,
) -> (StatusCode, String) {
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("x-carrier-id", id)
                .header("x-carrier-timestamp", ts.to_string())
                .header("x-carrier-signature", sig)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let st = r.status();
    (
        st,
        String::from_utf8_lossy(&axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap())
            .to_string(),
    )
}

#[tokio::test]
async fn a_carrier_signed_reply_is_accepted_and_audited_under_the_carrier() {
    use patient_administration_system::api::rest::carrier_auth::sign;
    let app = carrier_app().await;
    let body = r#"{"message_id":"m1","action":"confirm"}"#;
    let ts = now();
    let (st, out) = carrier_post(
        &app,
        "/api/write-back/replies",
        "twilio",
        ts,
        &sign(SECRET.as_bytes(), ts, body.as_bytes()),
        body,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        out,
        format!("carrier:twilio|{body}"),
        "the handler sees the intact body and the carrier identity, not anything the sender claimed"
    );
}

#[tokio::test]
async fn a_carrier_may_post_receipts_and_voice_key_presses_too() {
    use patient_administration_system::api::rest::carrier_auth::sign;
    let app = carrier_app().await;
    for path in [
        "/api/write-back/receipts",
        "/api/write-back/ivr/menu",
        "/api/write-back/ivr/press",
    ] {
        let body = r#"{"token":"t","digit":"1"}"#;
        let ts = now();
        let (st, out) = carrier_post(
            &app,
            path,
            "twilio",
            ts,
            &sign(SECRET.as_bytes(), ts, body.as_bytes()),
            body,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{path}");
        assert!(out.starts_with("carrier:twilio|"), "{path}: {out}");
    }
}

/// What the handlers would record as where the request came from.
async fn origin(headers: HeaderMap) -> String {
    let get = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-")
            .to_string()
    };
    format!("{}|{}", get("x-user-ip"), get("x-user-agent"))
}

/// NFR-44: the audit log's address and client are the connection's, not what a caller wrote; only a trusted
/// service may name them for the person it acts for, and then only an address that is one.
#[tokio::test]
async fn only_a_trusted_service_may_say_where_a_request_came_from() {
    let routes = || {
        Router::new()
            .route("/api/echo", get(origin))
            .route("/api/write-back/replies", post(origin))
    };
    let auth = UserAuth::build(UserAuthConfig {
        carrier_secrets: Some(format!("twilio={SECRET}")),
        ..cfg()
    })
    .await
    .unwrap()
    .unwrap();
    // The server puts the connection's peer address in the request (`rate_limit::client_address`).
    let peer: std::net::IpAddr = "203.0.113.9".parse().unwrap();
    let app = with_user_auth(routes(), auth.clone()).layer(axum::Extension(peer));
    let person = Tok::default().attr("access", "write").mint();
    let service = Tok::default().attr("svc", "true").mint();
    let forged = [
        ("x-user-ip", "10.9.9.9"),
        ("x-user-agent", "someone else's browser"),
        ("user-agent", "curl/8"),
    ];

    let (st, out) = call(&app, "GET", "/api/echo", Some(&person), &forged).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        out, "203.0.113.9|curl/8",
        "a person's own claim is replaced by the connection's address and the real client"
    );
    let (_, out) = call(&app, "GET", "/api/echo", Some(&person), &[]).await;
    assert_eq!(out, "203.0.113.9|-");

    let (_, out) = call(
        &app,
        "GET",
        "/api/echo",
        Some(&service),
        &[
            ("x-user-ip", "198.51.100.7"),
            ("x-user-agent", "Firefox"),
            ("user-agent", "node"),
        ],
    )
    .await;
    assert_eq!(
        out, "198.51.100.7|Firefox",
        "a trusted service names the person's address and client"
    );
    let (_, out) = call(
        &app,
        "GET",
        "/api/echo",
        Some(&service),
        &[
            ("x-user-ip", "10.0.0.1, 10.0.0.2; drop"),
            ("user-agent", "node"),
        ],
    )
    .await;
    assert_eq!(out, "-|-", "what is not an address is not recorded as one");
    let (_, out) = call(&app, "GET", "/api/echo", Some(&service), &[]).await;
    assert_eq!(
        out, "-|-",
        "a service that names nobody's address records none, not its own"
    );
    let long = "a".repeat(2000);
    let (_, out) = call(
        &app,
        "GET",
        "/api/echo",
        Some(&person),
        &[("user-agent", long.as_str())],
    )
    .await;
    assert_eq!(
        out.len(),
        "203.0.113.9|".len() + 300,
        "a client is cut short"
    );

    // A carrier is not a trusted service either.
    use patient_administration_system::api::rest::carrier_auth::sign;
    let body = r#"{"message_id":"m1","action":"confirm"}"#;
    let ts = now();
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/write-back/replies")
                .header("x-carrier-id", "twilio")
                .header("x-carrier-timestamp", ts.to_string())
                .header(
                    "x-carrier-signature",
                    sign(SECRET.as_bytes(), ts, body.as_bytes()),
                )
                .header("x-user-ip", "10.9.9.9")
                .header("x-user-agent", "forged")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let out = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out), "203.0.113.9|-");

    // With no connection (a request the MLLP listener hands on), a person's claim is dropped, not kept.
    let no_peer = with_user_auth(routes(), auth);
    let (_, out) = call(&no_peer, "GET", "/api/echo", Some(&person), &forged).await;
    assert_eq!(out, "-|curl/8");
}

#[tokio::test]
async fn a_carrier_cannot_forge_replay_or_wander() {
    use patient_administration_system::api::rest::carrier_auth::sign;
    let app = carrier_app().await;
    let body = r#"{"message_id":"m1","action":"cancel"}"#;
    let ts = now();
    let good = sign(SECRET.as_bytes(), ts, body.as_bytes());
    // Tampered body, wrong secret, another carrier's id, unknown carrier, stale timestamp, no signature.
    for (name, id, t, sig, b) in [
        (
            "tampered body",
            "twilio",
            ts,
            good.clone(),
            r#"{"message_id":"m1","action":"confirm"}"#,
        ),
        (
            "wrong secret",
            "twilio",
            ts,
            sign(b"not-the-secret-0123456789", ts, body.as_bytes()),
            body,
        ),
        ("another carrier's id", "wa", ts, good.clone(), body),
        ("unknown carrier", "evil", ts, good.clone(), body),
        (
            "stale",
            "twilio",
            ts - 3600,
            sign(SECRET.as_bytes(), ts - 3600, body.as_bytes()),
            body,
        ),
        (
            "future",
            "twilio",
            ts + 3600,
            sign(SECRET.as_bytes(), ts + 3600, body.as_bytes()),
            body,
        ),
        ("no signature", "twilio", ts, String::new(), body),
    ] {
        let (st, out) = carrier_post(&app, "/api/write-back/replies", id, t, &sig, b).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{name}");
        assert!(
            !out.contains(SECRET) && !out.contains("stale") && !out.contains("signature"),
            "{name}: says nothing about why: {out}"
        );
    }
    // A valid carrier credential opens nothing but the write-back API.
    let (st, _) = carrier_post(
        &app,
        "/api/echo",
        "twilio",
        ts,
        &sign(SECRET.as_bytes(), ts, body.as_bytes()),
        body,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "a carrier cannot reach other endpoints"
    );
    // Nor can it read the staff list of replies, or use any method but POST on its own endpoints.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/inbound-texts/open")
                .header("x-carrier-id", "twilio")
                .header("x-carrier-timestamp", ts.to_string())
                .header("x-carrier-signature", sign(SECRET.as_bytes(), ts, b""))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        StatusCode::UNAUTHORIZED,
        "a carrier cannot read the staff list"
    );
    // A forged X-User-Id from the carrier is discarded in favour of its own id.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/write-back/replies")
                .header("x-carrier-id", "twilio")
                .header("x-carrier-timestamp", ts.to_string())
                .header("x-carrier-signature", sign(SECRET.as_bytes(), ts, b"x"))
                .header("x-user-id", "admin")
                .body(Body::from("x"))
                .unwrap(),
        )
        .await
        .unwrap();
    let out = String::from_utf8_lossy(&axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap())
        .to_string();
    assert_eq!(out, "carrier:twilio|x");
}

#[tokio::test]
async fn weak_or_duplicate_carrier_secrets_stop_start_up() {
    for spec in [
        "twilio=short",
        "twilio=carrier-secret-0123456789,twilio=carrier-secret-9876543210",
        "noequals",
    ] {
        assert!(
            UserAuth::build(UserAuthConfig {
                carrier_secrets: Some(spec.into()),
                ..cfg()
            })
            .await
            .is_err(),
            "{spec}"
        );
    }
}

#[tokio::test]
async fn a_handler_can_ask_about_a_resource_the_path_does_not_name() {
    use axum::{Extension, http::Method};
    // FR-202: this is how `POST /fhir` asks about each entry of a Bundle.
    async fn ask(Extension(auth): Extension<RequestAuth>) -> String {
        format!(
            "{} {}",
            auth.allows(&Method::POST, "/fhir/Slot"),
            auth.allows(&Method::POST, "/api/patients/import"),
        )
    }
    let app = with_user_auth(Router::new().route("/fhir", post(ask)), per_user().await);
    let write = Tok::default().attr("access", "write").mint();
    let (status, body) = call(&app, "POST", "/fhir", Some(&write), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "true false", "the same rule as the path would meet");
    // A read-only caller never reaches the handler.
    let read = Tok::default().mint();
    assert_eq!(
        call(&app, "POST", "/fhir", Some(&read), &[]).await.0,
        StatusCode::FORBIDDEN
    );
}

/// FND-35. Exercise both the initial HTML and its refresh with the same credentials.
/// A closed pool gives the panels their empty states without needing a running database.
#[tokio::test]
async fn the_dashboard_only_embeds_and_refreshes_audit_for_an_administrator() {
    use patient_administration_system::api::dashboard::{dashboard_audit, dashboard_page};
    use patient_administration_system::api::rest::AppState;
    use patient_administration_system::streaming::InMemoryEventPublisher;

    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/pas").unwrap();
    pool.close().await;
    let state = AppState::new(pool, Arc::new(InMemoryEventPublisher::new()));
    let dashboard = Router::new()
        .route("/dashboard", get(dashboard_page))
        .route("/dashboard/audit", get(dashboard_audit))
        .with_state(state);
    let app = with_user_auth(dashboard, per_user().await);
    for (who, token, allowed) in [
        ("reader", Tok::default(), false),
        ("writer", Tok::default().attr("access", "write"), false),
        ("admin", Tok::default().attr("access", "admin"), true),
        ("service", Tok::default().attr("svc", "true"), true),
    ] {
        let bearer = token.mint();
        let (status, html) = call(&app, "GET", "/dashboard", Some(&bearer), &[]).await;
        assert_eq!(status, StatusCode::OK, "{who}");
        assert!(html.contains("Ward occupancy"), "{who}");
        for marker in ["Recent audit", "No audit entries", "/dashboard/audit"] {
            assert_eq!(html.contains(marker), allowed, "{who}: {marker}");
        }
        let expected = if allowed {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        };
        for method in ["GET", "HEAD"] {
            let (status, body) = call(&app, method, "/dashboard/audit", Some(&bearer), &[]).await;
            assert_eq!(status, expected, "{who}: {method}");
            assert_eq!(
                body.contains("No audit entries"),
                allowed && method == "GET"
            );
        }
    }
}

#[tokio::test]
async fn administrator_only_routes_refuse_a_user_without_the_admin_attribute() {
    // OFH-6: one route or more from each administrator row of the role table in
    // spec/03-stakeholders-and-users.md, refused for a read-only and for a write user, let through for an
    // administrator and for the UI's trusted service token.
    let app = app(per_user().await);
    let plain = Tok::default().mint();
    let write = Tok::default().attr("access", "write").mint();
    let admin = Tok::default().attr("access", "admin").mint();
    let svc = Tok::default().attr("svc", "true").mint();
    for (method, path) in [
        // Tolerances: set, reset, acknowledge an alert.
        ("PUT", "/api/tolerances/lateness"),
        ("DELETE", "/api/tolerances/lateness"),
        ("POST", "/api/tolerance-alerts/1/acknowledge"),
        // Operational metrics, notification subscribers, the messaging pause.
        ("GET", "/api/admin/metrics"),
        ("GET", "/api/admin/jobs"),
        ("GET", "/api/admin/subscriptions"),
        ("POST", "/api/admin/subscriptions/1"),
        ("PUT", "/api/admin/messaging/pause"),
        // The outbox lists, and the subscribers as FHIR shows them (FND-165, FND-167).
        ("GET", "/api/admin/outbox/unpublished"),
        ("GET", "/api/admin/outbox/dead-letters"),
        ("POST", "/api/admin/outbox/dead-letters/1/replay"),
        ("GET", "/api/admin/a-route-added-later"),
        ("GET", "/fhir/Subscription"),
        ("HEAD", "/fhir/Subscription"),
        ("GET", "/fhir/Subscription/1"),
        // Record holds and retention dispositions.
        ("GET", "/api/record-holds"),
        ("POST", "/api/record-holds/1/release"),
        ("GET", "/api/patients/1/record-holds"),
        ("POST", "/api/patients/1/record-holds"),
        ("GET", "/api/patients/1/retention-dispositions"),
        ("POST", "/api/patients/1/retention-dispositions"),
        ("GET", "/api/retention-dispositions/cleared"),
        // Audit reads and bulk exports.
        ("GET", "/api/audit/recent"),
        ("GET", "/api/audit/export"),
        ("GET", "/api/patients/export.csv"),
        ("GET", "/api/patients/1/subject-access"),
        ("GET", "/fhir/$export"),
        // Safety and governance gates.
        ("POST", "/api/noshow/reviews"),
        ("PUT", "/api/noshow/rollout/cardiology"),
        ("PUT", "/api/follow-up-policies/oncology"),
        ("PUT", "/api/virtual-ok-services/dermatology"),
        ("PUT", "/api/analytics/deprivation-lookup"),
        ("PUT", "/api/identity-proofings/user-1"),
    ] {
        for (who, token) in [("read-only", &plain), ("write", &write)] {
            let (st, _) = call(&app, method, path, Some(token), &[]).await;
            assert_eq!(st, StatusCode::FORBIDDEN, "{who}: {method} {path}");
        }
        // The administrator and the service token are let through (to a route this tiny app may not have).
        for token in [&admin, &svc] {
            let (st, _) = call(&app, method, path, Some(token), &[]).await;
            assert_ne!(st, StatusCode::FORBIDDEN, "{method} {path}");
            assert_ne!(st, StatusCode::UNAUTHORIZED, "{method} {path}");
        }
    }
    // The staff rows stay open to a write user: reading tolerances, and the staff routes.
    for (method, path) in [
        ("GET", "/api/tolerances"),
        ("GET", "/api/tolerances/status"),
        ("GET", "/api/patients"),
        ("POST", "/api/echo"),
    ] {
        let (st, _) = call(&app, method, path, Some(&write), &[]).await;
        assert_ne!(st, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn a_carrier_message_missing_a_header_or_too_large_is_refused() {
    let app = carrier_app().await;
    for missing in ["x-carrier-id", "x-carrier-timestamp", "x-carrier-signature"] {
        let mut b = Request::builder()
            .method("POST")
            .uri("/api/write-back/replies");
        for h in ["x-carrier-id", "x-carrier-timestamp", "x-carrier-signature"] {
            if h != missing {
                b = b.header(h, "x");
            }
        }
        let r = app
            .clone()
            .oneshot(b.body(Body::from("{}")).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "without {missing}");
    }
    let big = "x".repeat(2 * 1024 * 1024 + 1);
    let (st, _) = carrier_post(&app, "/api/write-back/replies", "twilio", now(), "00", &big).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn an_unreachable_key_service_fails_closed_and_the_refresh_keeps_trying() {
    let closed = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}/keys", l.local_addr().unwrap())
    };
    let auth = UserAuth::build(UserAuthConfig {
        keys_url: Some(closed),
        keys_json: None,
        issuer: ISSUER.into(),
        audience: AUDIENCE.into(),
        ..Default::default()
    })
    .await
    .unwrap()
    .unwrap();
    // Booted, but no token verifies until the keys load.
    let app = app(auth.clone());
    let (st, _) = call(&app, "GET", "/api/echo", Some(&Tok::default().mint()), &[]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    patient_administration_system::api::rest::user_auth::spawn_key_refresh(
        auth,
        std::time::Duration::from_millis(20),
    );
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    // The refresh failed quietly and the service is still refusing, not panicking.
    let (st, _) = call(&app, "GET", "/api/echo", Some(&Tok::default().mint()), &[]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_refresh_picks_up_keys_the_service_publishes_later() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let published = Arc::new(AtomicBool::new(false));
    let seen = published.clone();
    let served = Router::new().route(
        "/keys",
        get(move || {
            let doc = if seen.load(Ordering::SeqCst) {
                keys_json(1, KID)
            } else {
                r#"{"keys":[]}"#.to_string()
            };
            async move { ([("content-type", "application/json")], doc) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/keys", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    let auth = UserAuth::build(UserAuthConfig {
        keys_url: Some(url),
        keys_json: None,
        issuer: ISSUER.into(),
        audience: AUDIENCE.into(),
        ..Default::default()
    })
    .await
    .unwrap()
    .unwrap();
    patient_administration_system::api::rest::user_auth::spawn_key_refresh(
        auth.clone(),
        std::time::Duration::from_millis(20),
    );
    let app = app(auth);
    let token = Tok::default().mint();
    let (st, _) = call(&app, "GET", "/api/echo", Some(&token), &[]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "no key is published yet");
    published.store(true, Ordering::SeqCst);
    for _ in 0..250 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let (st, _) = call(&app, "GET", "/api/echo", Some(&token), &[]).await;
        if st == StatusCode::OK {
            return;
        }
    }
    panic!("the published key was never picked up");
}

#[test]
fn the_config_reads_its_defaults_from_the_environment() {
    let c = UserAuthConfig::from_env(Some("legacy".into())).unwrap();
    assert_eq!(c.legacy_token.as_deref(), Some("legacy"));
    if std::env::var("PAS_PASETO_ISSUER").is_err() {
        assert_eq!(c.issuer, "authentication-service");
    }
    if std::env::var("PAS_PASETO_AUDIENCE").is_err() {
        assert_eq!(c.audience, "patient-administration-system");
    }
}

/// Acting for a patient through the proxy is for a trusted service or an administrator, not for any signed-in user.
#[tokio::test]
async fn the_patient_proxy_refuses_an_ordinary_user() {
    let app = app(per_user().await);
    for (token, status) in [
        (
            Tok::default().attr("access", "write"),
            StatusCode::FORBIDDEN,
        ),
        (
            Tok::default().attr("access", "admin"),
            StatusCode::NOT_FOUND,
        ),
        (Tok::default().attr("svc", "true"), StatusCode::NOT_FOUND),
    ] {
        // The small router here has no such route, so whoever is let through finds nothing.
        let (st, body) = call(&app, "GET", "/api/proxy/patients", Some(&token.mint()), &[]).await;
        assert_eq!(st, status, "{body}");
    }
}

/// FND-69: a saved view shared with a role is open to whoever has that role in their token, and to no one else.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_shared_work_view_is_open_to_the_role_in_the_token() {
    use patient_administration_system::db::repositories::audit::UserContext;
    use patient_administration_system::work_queue::{NewView, WorkQueueService};
    let state = crate::common::build_state(&crate::common::database_url().unwrap()).await;
    let role = format!("booking-{}", uuid::Uuid::new_v4().simple());
    let svc = WorkQueueService::new(state.db.clone());
    let maker = format!("ann-{}", uuid::Uuid::new_v4().simple());
    let new = NewView {
        name: "Calls".into(),
        ..NewView::default()
    };
    let ctx = UserContext::system();
    let view = svc.save_view(&maker, new, &ctx).await.unwrap();
    svc.share_view(view.id, &maker, Some(&role), &ctx)
        .await
        .unwrap();
    let app = with_user_auth(
        patient_administration_system::api::rest::router(state),
        per_user().await,
    );
    let items = format!("/api/work-views/{}/items", view.id);
    let member = Tok {
        roles: vec![role.clone()],
        ..Tok::default()
    };
    let (st, body) = call(&app, "GET", "/api/work-views", Some(&member.mint()), &[]).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body.contains(&view.id.to_string()), "{body}");
    let (st, body) = call(&app, "GET", &items, Some(&member.mint()), &[]).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    // Someone without the role, who says in a header that they are the maker.
    let other = Tok::default().mint();
    let says = [
        ("x-user-id", maker.as_str()),
        ("x-user-roles", role.as_str()),
    ];
    let (st, body) = call(&app, "GET", "/api/work-views", Some(&other), &says).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(!body.contains(&view.id.to_string()), "{body}");
    let (st, _) = call(&app, "GET", &items, Some(&other), &says).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

/// FR-289: what a caller may not send on its own, it may not send inside a batch either, and deleting a patient by
/// message needs what deleting one by REST needs.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_message_needs_the_same_permission_alone_and_in_a_batch() {
    let s = crate::common::build_state(&crate::common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(
            patient_administration_system::upstream::StubPersonClient::new(),
        ));
    let app = with_user_auth(
        patient_administration_system::api::rest::router(s.clone()),
        per_user().await,
    );
    let write = Tok::default().attr("access", "write").mint();
    let admin = Tok::default().attr("access", "admin").mint();
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let message = |event: &str, mrn: &str| {
        let mrg = if event == "A40" {
            format!("MRG|{tag}-B^^^HOSP^MR\r")
        } else {
            String::new()
        };
        format!(
            "MSH|^~\\&|{tag}|W|PAS|H|20261116120000||ADT^{event}|{}|P|2.5\rEVN|{event}|20261116120000\r\
             PID|1||{tag}-{mrn}^^^HOSP^MR||Lovelace^Ada||19900115|F\r{mrg}",
            uuid::Uuid::new_v4().simple()
        )
    };
    let send = async |path: &str, token: &str, body: String| {
        let r = Request::post(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/hl7-v2")
            .body(Body::from(body))
            .unwrap();
        let r = app.clone().oneshot(r).await.unwrap();
        let status = r.status();
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).to_string())
    };
    let batch = |messages: String| format!("BHS|^~\\&|{tag}|W\r{messages}BTS|1\r");
    let people = async || {
        let ctx = patient_administration_system::upstream::UserContext::system();
        let client = s.person_client.as_ref().unwrap();
        client.search("", 100, &ctx).await.unwrap().len()
    };

    // An ordinary message is allowed, alone and in a batch.
    let (status, ack) = send("/api/hl7/v2/patient", &write, message("A28", "A")).await;
    assert!(status.is_success() && ack.contains("MSA|AA|"), "{ack}");
    let (_, ack) = send("/api/hl7/v2/batch", &write, batch(message("A28", "B"))).await;
    assert!(ack.contains("MSA|AA|"), "{ack}");
    assert_eq!(people().await, 2);

    // Deleting and merging are not, alone or in a batch, and the refusal says nothing of the rule.
    for (path, event) in [("delete-patient", "A23"), ("merge", "A40")] {
        let alone = format!("/api/hl7/v2/{path}");
        let (status, _) = send(&alone, &write, message(event, "A")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{event}");
        let (_, ack) = send("/api/hl7/v2/batch", &write, batch(message(event, "A"))).await;
        assert!(
            ack.contains("MSA|AR|") && ack.contains("not allowed") && !ack.contains("MSA|AA|"),
            "{event}: {ack}"
        );
    }
    assert_eq!(people().await, 2, "nobody was deleted or merged");

    // The message refused does not stop the ones beside it, and an administrator may send it.
    let mixed = batch(message("A23", "A") + &message("A28", "C"));
    let (_, ack) = send("/api/hl7/v2/batch", &write, mixed).await;
    assert!(ack.contains("MSA|AR|") && ack.contains("MSA|AA|"), "{ack}");
    assert_eq!(people().await, 3);
    let (_, ack) = send("/api/hl7/v2/batch", &admin, batch(message("A40", "A"))).await;
    assert!(ack.contains("MSA|AA|"), "{ack}");
    assert_eq!(people().await, 2);
}
