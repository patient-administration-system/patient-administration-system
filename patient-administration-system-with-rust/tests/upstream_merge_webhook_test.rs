//! Integration tests for the v0.44.0 Phase 3a inbound merge webhooks:
//! `POST /api/upstream/person-merged` and
//! `POST /api/upstream/worker-merged`.
//!
//! These tests do touch the DB — they exercise `upstream_inbox` dedupe
//! and audit_log writes — so they gate on `DATABASE_URL`. They run
//! against a freshly-migrated DB.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use sha2::Sha256;
use tower::ServiceExt;
use uuid::Uuid;

/// The tests below set and clear process-wide environment variables (the webhook
/// secrets). Cargo runs a binary's tests on parallel threads, so they take this
/// lock to run one at a time.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

fn sign(secret: &[u8], body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256>>::new_from_slice(secret).unwrap();
    mac.update(body);
    format!(
        "sha256={}",
        mac.finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn test_person_merged_webhook_without_secret_returns_503() {
    let _env_guard = ENV_LOCK.lock().await;
    let Some(url) = common::database_url() else {
        return;
    };
    // SAFETY: tests are serial via cargo's per-binary process model; only
    // one test in this binary touches PERSON_SERVICE_WEBHOOK_SECRET
    // at a time.
    unsafe {
        std::env::remove_var("PERSON_SERVICE_WEBHOOK_SECRET");
    }
    let state = common::build_state(&url).await;
    let app = patient_administration_system::api::rest::router(state);

    let body = serde_json::json!({
        "source_id": Uuid::new_v4(),
        "target_id": Uuid::new_v4(),
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/upstream/person-merged")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn test_person_merged_webhook_wrong_signature_returns_401() {
    let _env_guard = ENV_LOCK.lock().await;
    let Some(url) = common::database_url() else {
        return;
    };
    unsafe {
        std::env::set_var("PERSON_SERVICE_WEBHOOK_SECRET", "right");
    }
    let state = common::build_state(&url).await;
    let app = patient_administration_system::api::rest::router(state);

    let body = serde_json::json!({
        "source_id": Uuid::new_v4(),
        "target_id": Uuid::new_v4(),
    });
    let body_bytes = serde_json::to_vec(&body).unwrap();
    let bad_sig = sign(b"wrong", &body_bytes);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/upstream/person-merged")
                .header("content-type", "application/json")
                .header("x-upstream-signature", bad_sig)
                .body(Body::from(body_bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let env = body_json(resp).await;
    assert_eq!(env["code"], serde_json::json!("unsigned_webhook"));
    unsafe {
        std::env::remove_var("PERSON_SERVICE_WEBHOOK_SECRET");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn test_person_merged_webhook_happy_path_applied_then_dedupe() {
    let _env_guard = ENV_LOCK.lock().await;
    let Some(url) = common::database_url() else {
        return;
    };
    unsafe {
        std::env::set_var("PERSON_SERVICE_WEBHOOK_SECRET", "shared");
    }
    let state = common::build_state(&url).await;

    // Two fresh PAS-owned ids; nothing else in the DB references them.
    let body = serde_json::json!({
        "source_id": Uuid::new_v4(),
        "target_id": Uuid::new_v4(),
        "event_id": Uuid::new_v4(),
    });
    let body_bytes = serde_json::to_vec(&body).unwrap();
    let sig = sign(b"shared", &body_bytes);

    // First call — applied.
    let resp = patient_administration_system::api::rest::router(state.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/upstream/person-merged")
                .header("content-type", "application/json")
                .header("x-upstream-signature", &sig)
                .body(Body::from(body_bytes.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let env = body_json(resp).await;
    assert_eq!(env["data"]["applied"], Value::Bool(true));

    // Second call with the same body — duplicate (idempotent).
    let resp = patient_administration_system::api::rest::router(state.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/upstream/person-merged")
                .header("content-type", "application/json")
                .header("x-upstream-signature", &sig)
                .body(Body::from(body_bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let env = body_json(resp).await;
    assert_eq!(env["data"]["applied"], Value::Bool(false));
    assert_eq!(env["data"]["reason"], serde_json::json!("duplicate"));

    unsafe {
        std::env::remove_var("PERSON_SERVICE_WEBHOOK_SECRET");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn test_person_merged_self_merge_returns_400() {
    let _env_guard = ENV_LOCK.lock().await;
    let Some(url) = common::database_url() else {
        return;
    };
    unsafe {
        std::env::set_var("PERSON_SERVICE_WEBHOOK_SECRET", "shared");
    }
    let state = common::build_state(&url).await;
    let app = patient_administration_system::api::rest::router(state);
    let same = Uuid::new_v4();
    let body = serde_json::json!({ "source_id": same, "target_id": same });
    let body_bytes = serde_json::to_vec(&body).unwrap();
    let sig = sign(b"shared", &body_bytes);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/upstream/person-merged")
                .header("content-type", "application/json")
                .header("x-upstream-signature", sig)
                .body(Body::from(body_bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    unsafe {
        std::env::remove_var("PERSON_SERVICE_WEBHOOK_SECRET");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn test_worker_merged_webhook_happy_path() {
    let _env_guard = ENV_LOCK.lock().await;
    let Some(url) = common::database_url() else {
        return;
    };
    unsafe {
        std::env::set_var("WORKER_SERVICE_WEBHOOK_SECRET", "wsecret");
    }
    let state = common::build_state(&url).await;
    let body = serde_json::json!({
        "source_id": Uuid::new_v4(),
        "target_id": Uuid::new_v4(),
        "event_id": Uuid::new_v4(),
    });
    let body_bytes = serde_json::to_vec(&body).unwrap();
    let sig = sign(b"wsecret", &body_bytes);
    let resp = patient_administration_system::api::rest::router(state)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/upstream/worker-merged")
                .header("content-type", "application/json")
                .header("x-upstream-signature", sig)
                .body(Body::from(body_bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let env = body_json(resp).await;
    assert_eq!(env["data"]["applied"], Value::Bool(true));
    unsafe {
        std::env::remove_var("WORKER_SERVICE_WEBHOOK_SECRET");
    }
}

async fn post_webhook(
    app: &axum::Router,
    path: &str,
    body: &[u8],
    signature: Option<&str>,
    event_header: Option<&str>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    if let Some(s) = signature {
        b = b.header("x-upstream-signature", s);
    }
    if let Some(e) = event_header {
        b = b.header("x-upstream-event-id", e);
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body.to_vec())).unwrap())
        .await
        .unwrap();
    let st = resp.status();
    (st, body_json(resp).await)
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_worker_webhook_refuses_what_it_cannot_trust_and_ignores_a_replay() {
    let _env_guard = ENV_LOCK.lock().await;
    let url = common::database_url().unwrap();
    let app = patient_administration_system::api::rest::router(common::build_state(&url).await);
    let path = "/api/upstream/worker-merged";
    let body = serde_json::to_vec(&serde_json::json!({
        "source_id": Uuid::new_v4(), "target_id": Uuid::new_v4()
    }))
    .unwrap();

    // No secret configured: refused outright.
    unsafe { std::env::remove_var("WORKER_SERVICE_WEBHOOK_SECRET") };
    let (st, _) = post_webhook(&app, path, &body, Some(&sign(b"s", &body)), None).await;
    assert!(st.is_server_error(), "{st}");

    unsafe { std::env::set_var("WORKER_SERVICE_WEBHOOK_SECRET", "wsecret") };
    // Every way a signature can be wrong is a 401.
    for bad in [
        None,
        Some("deadbeef"),
        Some("sha256=zz"),
        Some("sha256=abc"),
        Some("sha256=00"),
    ] {
        let (st, _) = post_webhook(&app, path, &body, bad, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{bad:?}");
    }
    let wrong = sign(b"other", &body);
    let (st, _) = post_webhook(&app, path, &body, Some(&wrong), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Signed, but not a merge: malformed, and a merge of a record into itself.
    let junk = b"not json".to_vec();
    let (st, _) = post_webhook(&app, path, &junk, Some(&sign(b"wsecret", &junk)), None).await;
    assert!(st.is_client_error());
    let same = Uuid::new_v4();
    let selfmerge =
        serde_json::to_vec(&serde_json::json!({"source_id": same, "target_id": same})).unwrap();
    let (st, _) = post_webhook(
        &app,
        path,
        &selfmerge,
        Some(&sign(b"wsecret", &selfmerge)),
        None,
    )
    .await;
    assert!(st.is_client_error());

    // Without an event id the pair makes one, so the same message twice is applied once.
    let good = sign(b"wsecret", &body);
    let (st, v) = post_webhook(&app, path, &body, Some(&good), None).await;
    assert_eq!(
        (st, &v["data"]["applied"]),
        (StatusCode::OK, &Value::Bool(true))
    );
    let (_, v) = post_webhook(&app, path, &body, Some(&good), None).await;
    assert_eq!(v["data"]["applied"], Value::Bool(false));
    assert_eq!(v["data"]["reason"], "duplicate");
    // The signature does not cover a header, so an id in one does not make a repeat look new (FND-50).
    for header in [Uuid::new_v4().to_string(), "not-an-id".to_string()] {
        let (st, v) = post_webhook(&app, path, &body, Some(&good), Some(&header)).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["data"]["applied"], Value::Bool(false), "{header}");
    }

    unsafe { std::env::remove_var("WORKER_SERVICE_WEBHOOK_SECRET") };
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_merge_moves_the_rows_of_the_old_record_to_the_new_one_and_audits_it() {
    use patient_administration_system::db::row::RowExt;
    use patient_administration_system::db::sql::{Conn, Stmt};
    let _env_guard = ENV_LOCK.lock().await;
    let url = common::database_url().unwrap();
    let state = common::build_state(&url).await;
    let db = state.db.clone();
    let app = patient_administration_system::api::rest::router(state);
    unsafe {
        std::env::set_var("PERSON_SERVICE_WEBHOOK_SECRET", "psecret");
        std::env::set_var("WORKER_SERVICE_WEBHOOK_SECRET", "wsecret");
    }
    let (old_person, new_person) = (Uuid::new_v4(), Uuid::new_v4());
    let (old_worker, new_worker) = (Uuid::new_v4(), Uuid::new_v4());
    let appt = Uuid::new_v4();
    db.run(Stmt::new(
        "INSERT INTO appointments (id, person_id, worker_id, start_datetime, end_datetime, status, created_at, updated_at) \
         VALUES ($1,$2,$3, now() + interval '30 days', now() + interval '30 days 30 minutes', 'booked', now(), '2001-01-01Z')",
        [appt.into(), old_person.into(), old_worker.into()],
    ))
    .await
    .unwrap();
    // TSC-6: an adjustment moved to the surviving person is a change a Flag poll sees.
    let adj = Uuid::new_v4();
    db.run(Stmt::new(
        "INSERT INTO reasonable_adjustments (id, person_id, category, code, recorded_by, recorded_at, updated_at) \
         VALUES ($1, $2, 'physical_access', 'step_free', 'Receptionist', '2001-01-01Z', '2001-01-01Z')",
        [adj.into(), old_person.into()],
    ))
    .await
    .unwrap();

    let send = |path: &'static str, secret: &'static [u8], src: Uuid, dst: Uuid| {
        let app = app.clone();
        async move {
            let body = serde_json::to_vec(&serde_json::json!({"source_id": src, "target_id": dst}))
                .unwrap();
            post_webhook(&app, path, &body, Some(&sign(secret, &body)), None).await
        }
    };
    let (st, _) = send(
        "/api/upstream/person-merged",
        b"psecret",
        old_person,
        new_person,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send(
        "/api/upstream/worker-merged",
        b"wsecret",
        old_worker,
        new_worker,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let row = db
        .one(Stmt::new(
            "SELECT person_id, worker_id, updated_at > now() - interval '1 hour' AS fresh FROM appointments WHERE id = $1",
            [appt.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.col::<Uuid>("person_id").unwrap(), new_person);
    assert_eq!(row.col::<Uuid>("worker_id").unwrap(), new_worker);
    assert!(
        row.col::<bool>("fresh").unwrap(),
        "TSC-6: the merge sets the moved appointment's updated_at"
    );
    let moved = db
        .one(Stmt::new(
            "SELECT person_id, updated_at > now() - interval '1 hour' AS fresh FROM reasonable_adjustments WHERE id = $1",
            [adj.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved.col::<Uuid>("person_id").unwrap(), new_person);
    assert!(
        moved.col::<bool>("fresh").unwrap(),
        "the move sets updated_at"
    );
    for action in ["upstream_person_merged", "upstream_worker_merged"] {
        let n = db
            .count(Stmt::new(
                "SELECT count(*) AS n FROM audit_log WHERE action = $1 AND entity_id = ANY($2)",
                [action.into(), vec![old_person, old_worker].into()],
            ))
            .await
            .unwrap();
        assert!(n >= 1, "{action} is audited");
    }
    unsafe {
        std::env::remove_var("PERSON_SERVICE_WEBHOOK_SECRET");
        std::env::remove_var("WORKER_SERVICE_WEBHOOK_SECRET");
    }
}

/// TSC-6: a worker merge marks the rows it moves to the surviving worker as changed.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_worker_merge_marks_the_moved_appointment_changed() {
    use patient_administration_system::db::row::RowExt;
    use patient_administration_system::db::sql::{Conn, Stmt};
    let _env_guard = ENV_LOCK.lock().await;
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = state.db.clone();
    let app = patient_administration_system::api::rest::router(state);
    unsafe {
        std::env::set_var("WORKER_SERVICE_WEBHOOK_SECRET", "wsecret");
    }
    let (old_worker, new_worker, appt) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    db.run(Stmt::new(
        "INSERT INTO appointments (id, person_id, worker_id, start_datetime, end_datetime, status, created_at, updated_at) \
         VALUES ($1, $2, $3, now() + interval '30 days', now() + interval '30 days 30 minutes', 'booked', now(), '2001-01-01Z')",
        [appt.into(), Uuid::new_v4().into(), old_worker.into()],
    ))
    .await
    .unwrap();
    let body =
        serde_json::to_vec(&serde_json::json!({"source_id": old_worker, "target_id": new_worker}))
            .unwrap();
    let (st, _) = post_webhook(
        &app,
        "/api/upstream/worker-merged",
        &body,
        Some(&sign(b"wsecret", &body)),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let row = db
        .one(Stmt::new(
            "SELECT worker_id, updated_at > now() - interval '1 hour' AS fresh FROM appointments WHERE id = $1",
            [appt.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.col::<Uuid>("worker_id").unwrap(), new_worker);
    assert!(
        row.col::<bool>("fresh").unwrap(),
        "the worker merge sets updated_at"
    );
    unsafe {
        std::env::remove_var("WORKER_SERVICE_WEBHOOK_SECRET");
    }
}

/// Two people from another system, and a way to say that they are one.
struct Pair {
    s: patient_administration_system::api::rest::AppState,
    tag: String,
    old: Uuid,
    new: Uuid,
}

impl Pair {
    async fn new() -> Self {
        let s = common::build_state(&common::database_url().unwrap())
            .await
            .with_person_client(std::sync::Arc::new(
                patient_administration_system::upstream::StubPersonClient::new(),
            ));
        let mut p = Pair {
            s,
            tag: Uuid::new_v4().simple().to_string(),
            old: Uuid::nil(),
            new: Uuid::nil(),
        };
        p.old = p.person("OLD-").await;
        p.new = p.person("").await;
        assert_ne!(p.old, p.new);
        p
    }

    async fn hl7(&self, path: &str, event: &str, mrn: &str, rest: &str) -> String {
        let body = format!(
            "MSH|^~\\&|EMR|CLINIC|PAS|HOSP|20260105||{event}|{}|P|2.5\r{rest}\r\
             PID|1||{mrn}{}^^^HOSP^MR||Lovelace^Ada{mrn}||19900115|F\r\
             MRG|OLD-{}^^^HOSP^MR\r",
            Uuid::new_v4().simple(),
            self.tag,
            self.tag,
        );
        let resp = patient_administration_system::api::rest::router(self.s.clone())
            .oneshot(
                Request::post(format!("/api/hl7/v2/{path}"))
                    .header("content-type", "application/hl7-v2")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        String::from_utf8(to_bytes(resp.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
    }

    /// The id a booking by message gives the patient.
    async fn person(&self, mrn: &str) -> Uuid {
        let sch = format!("SCH|{}||||||visit||10|min|^^^202601050900", Uuid::new_v4());
        let ack = self.hl7("schedule-book", "SIU^S12", mrn, &sch).await;
        let at = ack.find("filler=").unwrap_or_else(|| panic!("{ack}")) + 7;
        let id = Uuid::parse_str(&ack[at..at + 36]).unwrap();
        patient_administration_system::db::repositories::appointment::AppointmentRepository::find_by_id(&self.s.db, id)
            .await
            .unwrap()
            .unwrap()
            .person_id
    }

    async fn by_message(&self) {
        let ack = self.hl7("merge", "ADT^A40", "", "EVN|A40|20260105").await;
        assert!(ack.contains("MSA|AA"), "{ack}");
    }

    async fn by_webhook(&self) {
        webhook(&self.s, "person", self.old, self.new).await;
    }

    async fn run(&self, sql: &str, binds: Vec<patient_administration_system::db::sql::Param>) {
        use patient_administration_system::db::sql::{Conn, Stmt};
        self.s.db.run(Stmt::new(sql, binds)).await.unwrap();
    }

    async fn count(
        &self,
        sql: &str,
        binds: Vec<patient_administration_system::db::sql::Param>,
    ) -> u64 {
        use patient_administration_system::db::sql::{Conn, Stmt};
        self.s.db.count(Stmt::new(sql, binds)).await.unwrap()
    }
}

/// Send a signed merge of two people or two workers.
async fn webhook(
    s: &patient_administration_system::api::rest::AppState,
    of: &str,
    old: Uuid,
    new: Uuid,
) {
    let var = format!("{}_SERVICE_WEBHOOK_SECRET", of.to_uppercase());
    unsafe { std::env::set_var(&var, "secret") };
    let body =
        serde_json::to_vec(&serde_json::json!({"source_id": old, "target_id": new})).unwrap();
    let app = patient_administration_system::api::rest::router(s.clone());
    let path = format!("/api/upstream/{of}-merged");
    let (st, v) = post_webhook(&app, &path, &body, Some(&sign(b"secret", &body)), None).await;
    unsafe { std::env::remove_var(&var) };
    assert_eq!(st, StatusCode::OK, "{v}");
}

/// FND-77: both records hold the same policy, which one person can have in force only once.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn two_records_with_the_same_policy_merge_and_one_cover_is_left() {
    let _env_guard = ENV_LOCK.lock().await;
    for by_message in [false, true] {
        let p = Pair::new().await;
        let account = Uuid::new_v4();
        for (person, policy, account) in [
            (p.old, "P-1", Some(account)),
            (p.old, "P-2", None),
            (p.new, "P-1", None),
        ] {
            p.run(
                "INSERT INTO coverages (id, person_id, account_id, status, kind, payor_name, policy_number, relationship, start_date) \
                 VALUES (gen_random_uuid(), $1, $2, 'active', 'insurance', 'Payor', $3, 'self', '2026-01-01')",
                vec![person.into(), account.into(), policy.into()],
            )
            .await;
        }
        if by_message {
            p.by_message().await;
        } else {
            p.by_webhook().await;
        }
        let active = "SELECT count(*) AS n FROM coverages WHERE person_id = $1 AND status = 'active' AND policy_number = $2";
        for policy in ["P-1", "P-2"] {
            assert_eq!(p.count(active, vec![p.new.into(), policy.into()]).await, 1);
        }
        let ended = "SELECT count(*) AS n FROM coverages c JOIN audit_log l ON l.entity_id = c.id AND l.action = 'end_duplicate_on_merge' \
                     WHERE c.person_id = $1 AND c.status = 'cancelled' AND c.end_date = current_date";
        assert_eq!(p.count(ended, vec![p.new.into()]).await, 1);
        assert_eq!(
            p.count(
                "SELECT count(*) AS n FROM coverages WHERE account_id = $1 AND status = 'active'",
                vec![account.into()]
            )
            .await,
            1,
            "the account keeps its cover"
        );
        assert_eq!(
            p.count(
                "SELECT count(*) AS n FROM coverages WHERE person_id = $1",
                vec![p.old.into()]
            )
            .await,
            0
        );
    }
}

/// FND-78: "letter only" on the retired record was left behind when the other had a profile too.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_merge_keeps_the_needs_of_both_and_asks_a_person_to_check_what_differed() {
    use patient_administration_system::contact::ProfileInput;
    use patient_administration_system::db::repositories::audit::UserContext;
    let _env_guard = ENV_LOCK.lock().await;
    let ctx = UserContext::system();
    let p = Pair::new().await;
    for (person, needs, channel) in [
        (p.old, vec!["letter_only", "large_print"], None),
        (p.new, vec![], Some("sms")),
    ] {
        let input = ProfileInput {
            accessibility_needs: needs.into_iter().map(String::from).collect(),
            preferred_channel: channel.map(String::from),
            ..Default::default()
        };
        p.s.contact.put(person, input, &ctx).await.unwrap();
    }
    p.run(
        "UPDATE patient_communication_profiles SET interpreter_kind = 'bsl' WHERE person_id = $1",
        vec![p.old.into()],
    )
    .await;
    p.by_webhook().await;

    let row = p.s.contact.get(p.new).await.unwrap().unwrap().row;
    assert_eq!(row.accessibility_needs, ["large_print", "letter_only"]);
    assert_eq!(row.preferred_channel.as_deref(), Some("sms"));
    assert!(p.s.contact.get(p.old).await.unwrap().is_none());
    let bsl = "SELECT count(*) AS n FROM patient_communication_profiles WHERE person_id = $1 AND interpreter_kind = 'bsl'";
    assert_eq!(p.count(bsl, vec![p.new.into()]).await, 1);
    assert_eq!(common::audit_count(&p.s.db, p.new, "merge").await, 1);

    // A person is asked, until the needs are reviewed after the merge.
    let review =
        patient_administration_system::needs_review::NeedsReviewService::new(p.s.db.clone());
    let now = jiff::Timestamp::now();
    let mine = async || {
        common::every_page(|r| review.due(now, 12, r))
            .await
            .into_iter()
            .find(|d| d.person_id == p.new)
    };
    let due = mine().await.expect("on the list");
    assert_eq!(due.merge_differences, ["accessibility_needs"]);
    let item = "SELECT count(*) AS n FROM work_items WHERE kind = 'needs_review' AND person_id = $1 AND status = 'open'";
    let queue = patient_administration_system::work_queue::WorkQueueService::new(p.s.db.clone());
    queue.sync(now).await.unwrap();
    assert_eq!(p.count(item, vec![p.new.into()]).await, 1);
    review
        .record_review(p.new, "Nurse B", jiff::Timestamp::now(), &ctx)
        .await
        .unwrap();
    assert!(mine().await.is_none());
}

/// FND-103: a refusal of surveys holds after a merge, whichever record it was on.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_merge_keeps_a_refusal_of_surveys() {
    let _env_guard = ENV_LOCK.lock().await;
    for resumed_on_the_other in [false, true] {
        let p = Pair::new().await;
        let refuse = "INSERT INTO message_kind_refusals (subject, kind, source, resumed_at) VALUES ($1, 'survey', 'staff', CASE WHEN $2 THEN now() END)";
        p.run(
            refuse,
            vec![format!("person:{}", p.old).into(), false.into()],
        )
        .await;
        if resumed_on_the_other {
            p.run(
                refuse,
                vec![format!("person:{}", p.new).into(), true.into()],
            )
            .await;
        }
        p.by_webhook().await;
        let now = "SELECT count(*) AS n FROM message_kind_refusals WHERE subject = $1 AND kind = 'survey' AND resumed_at IS NULL";
        assert_eq!(
            p.count(now, vec![format!("person:{}", p.new).into()]).await,
            1
        );
        assert_eq!(
            p.count(now, vec![format!("person:{}", p.old).into()]).await,
            0
        );
    }
}

/// FND-103: what a clinician is away for holds for the slots and appointments of both their records.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_staff_merge_keeps_absences_and_applies_them() {
    use patient_administration_system::absences::{AbsenceService, AbsentKind, NewAbsence};
    use patient_administration_system::db::repositories::audit::UserContext;
    use patient_administration_system::db::repositories::{
        schedule::ScheduleRepository, slot::SlotRepository,
    };
    use patient_administration_system::models::schedule::{Schedule, ScheduleOwner, SlotStatus};
    let _env_guard = ENV_LOCK.lock().await;
    let s = common::build_state(&common::database_url().unwrap()).await;
    let ctx = UserContext::system();
    let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
    let schedule = Schedule::new(ScheduleOwner::Practitioner(new), "merge-clinic".to_string());
    let schedule = ScheduleRepository::create(&s.db, &schedule)
        .await
        .unwrap()
        .id;
    let free = common::free_slot(&s.db, schedule, 9).await;
    let taken = common::free_slot(&s.db, schedule, 10).await;
    let appt = s
        .scheduling
        .book_slot(taken.id, Uuid::new_v4(), &ctx)
        .await
        .unwrap();
    let absences = AbsenceService::new(s.db.clone());
    let day = patient_administration_system::time::days(1);
    let mut ids = Vec::new();
    for (owner_kind, owner_id) in [(AbsentKind::Practitioner, old), (AbsentKind::Room, old)] {
        let a = NewAbsence {
            owner_kind,
            owner_id,
            starts_at: free.start_datetime - day,
            ends_at: taken.end_datetime + day,
        };
        ids.push(absences.record(a, "Manager", &ctx).await.unwrap().id);
    }
    webhook(&s, "worker", old, new).await;
    assert_eq!(absences.get(ids[0]).await.unwrap().owner_id, new);
    assert_eq!(absences.get(ids[1]).await.unwrap().owner_id, old, "a room");
    let status = async |id| {
        SlotRepository::find_by_id(&s.db, id)
            .await
            .unwrap()
            .unwrap()
            .status
    };
    assert_eq!(status(free.id).await, SlotStatus::BlockedOut);
    assert_eq!(status(taken.id).await, SlotStatus::Busy);
    use patient_administration_system::db::sql::{Conn, Stmt};
    let listed = s
        .db
        .count(Stmt::new(
            "SELECT count(*) AS n FROM absence_appointments WHERE absence_id = $1 AND appointment_id = $2",
            [ids[0].into(), appt.id.into()],
        ))
        .await
        .unwrap();
    assert_eq!(listed, 1);
    // Taken back: the slot is free again.
    absences.withdraw(ids[0], "Manager", &ctx).await.unwrap();
    assert_eq!(status(free.id).await, SlotStatus::Free);
}

/// FND-103: a table that gains a person or a worker must say what a merge does with it.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_column_that_names_a_person_or_a_worker_is_handled_by_a_merge() {
    use patient_administration_system::db::row::RowExt;
    use patient_administration_system::db::sql::{Conn, Stmt};
    // The name of a letter, and the account a person signs in with: neither is a person's or a worker's id.
    const NOT_AN_ID: [&str; 2] = ["letter_templates", "identity_proofings.subject"];
    let merge = concat!(
        include_str!("../src/api/rest/upstream_proxy/webhooks.rs"),
        include_str!("../src/contact/merge.rs")
    );
    // The merge's own note of which two records it joins, the list of retired ids it writes, and an encounter.
    const ELSEWHERE: [&str; 5] = [
        "person_merges_under_way.source_id",
        "person_merges_under_way.target_id",
        "person_retired_ids.retired_id",
        "person_retired_ids.person_id",
        "triage_assessments.encounter_id",
    ];
    // The inventory says which columns name somebody, whatever they are called (FND-179).
    let inventory = include_str!("../../governance/personal-data-inventory.csv");
    let named_there: Vec<String> = inventory
        .lines()
        .filter_map(|l| {
            let mut cells = l.split(',');
            let (table, column, kind) = (cells.next()?, cells.next()?, cells.next()?);
            (kind == "identifier" && column.ends_with("_id")).then(|| format!("{table}.{column}"))
        })
        .collect();
    assert!(named_there.contains(&"coverages.subscriber_id".to_string()));
    let s = common::build_state(&common::database_url().unwrap()).await;
    let rows = s
        .db
        .all(Stmt::text(
            "SELECT c.table_name::text AS t, c.column_name::text AS c FROM information_schema.columns c \
             JOIN information_schema.tables b ON b.table_schema = c.table_schema AND b.table_name = c.table_name AND b.table_type = 'BASE TABLE' \
             WHERE c.table_schema = current_schema() \
               AND (c.column_name ~ '(person|worker|patient|practitioner)_id$' OR c.column_name IN ('subject', 'owner_id'))",
        ))
        .await
        .unwrap();
    assert!(rows.len() > 40, "{}", rows.len());
    for row in rows {
        let (table, column) = (
            row.col::<String>("t").unwrap(),
            row.col::<String>("c").unwrap(),
        );
        if NOT_AN_ID.contains(&table.as_str())
            || NOT_AN_ID.contains(&format!("{table}.{column}").as_str())
        {
            continue;
        }
        let named = format!("\"{table}\"");
        assert!(
            merge.contains(&named) || merge.contains(&format!("UPDATE {table} ")),
            "{table}.{column}: say in webhooks.rs what a merge does with it"
        );
    }
    for named in named_there {
        let (table, column) = named.split_once('.').unwrap();
        if ELSEWHERE.contains(&named.as_str()) {
            continue;
        }
        let moved =
            merge.contains(&format!("\"{table}\"")) || merge.contains(&format!("UPDATE {table} "));
        assert!(
            moved && merge.contains(column),
            "{named} names somebody: say in webhooks.rs what a merge does with it"
        );
    }
}

/// FND-157: withdrawing deleted the row, so the retired record's older consent was moved across and stood again.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_withdrawn_consent_stays_withdrawn_after_a_merge() {
    use patient_administration_system::db::repositories::audit::UserContext;
    let _env_guard = ENV_LOCK.lock().await;
    let ctx = UserContext::system();
    let standing = "SELECT count(*) AS n FROM transport_consents WHERE person_id = $1 AND withdrawn_at IS NULL";
    for (withdraws_new, consents_again) in [(true, false), (false, false), (true, true)] {
        let p = Pair::new().await;
        let t = &p.s.transport;
        for person in [p.old, p.new] {
            t.record_consent(person, "Nurse B", "asked", &ctx)
                .await
                .unwrap();
        }
        let who = if withdraws_new { p.new } else { p.old };
        t.withdraw_consent(who, &ctx).await.unwrap();
        assert!(t.withdraw_consent(who, &ctx).await.is_err(), "once");
        if consents_again {
            t.record_consent(who, "Nurse B", "asked again", &ctx)
                .await
                .unwrap();
        }
        p.by_webhook().await;
        assert_eq!(
            p.count(standing, vec![p.new.into()]).await,
            u64::from(consents_again),
            "{withdraws_new} {consents_again}"
        );
    }
}

/// FND-157, for marketing: the later decision is the one that counts, on whichever record it was made.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_older_consent_to_marketing_does_not_outlive_a_later_refusal() {
    use patient_administration_system::models::consent::ConsentType;
    use patient_administration_system::privacy::consent::has_consent;
    let _env_guard = ENV_LOCK.lock().await;
    let p = Pair::new().await;
    let consent = "INSERT INTO consents (id, person_id, consent_type, status, granted_date, revoked_date, created_at, updated_at) \
                   VALUES (gen_random_uuid(), $1, 'marketing', $2, $3::date, $4::date, now(), now())";
    p.run(
        consent,
        vec![
            p.old.into(),
            "active".into(),
            day(2026, 1, 5).into(),
            None::<jiff::civil::Date>.into(),
        ],
    )
    .await;
    p.run(
        consent,
        vec![
            p.new.into(),
            "revoked".into(),
            day(2026, 1, 1).into(),
            Some(day(2026, 3, 1)).into(),
        ],
    )
    .await;
    assert!(
        has_consent(&p.s.db, p.old, ConsentType::Marketing)
            .await
            .unwrap()
    );
    p.by_webhook().await;
    assert!(
        !has_consent(&p.s.db, p.new, ConsentType::Marketing)
            .await
            .unwrap()
    );
    // Asked again since, they said yes.
    p.run(
        consent,
        vec![
            p.new.into(),
            "active".into(),
            day(2026, 4, 1).into(),
            None::<jiff::civil::Date>.into(),
        ],
    )
    .await;
    assert!(
        has_consent(&p.s.db, p.new, ConsentType::Marketing)
            .await
            .unwrap()
    );
}

fn day(y: i16, m: i8, d: i8) -> jiff::civil::Date {
    jiff::civil::date(y, m, d)
}

/// FND-158: both records named the same daughter, and both grants stood after the merge. Staff ended one.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_merge_leaves_one_grant_for_each_proxy_and_ending_it_leaves_none() {
    use patient_administration_system::db::repositories::audit::UserContext;
    use patient_administration_system::proxy::{NewAuthority, ProxyService};
    let proxies = |p: &Pair| ProxyService::new(p.s.db.clone());
    let _env_guard = ENV_LOCK.lock().await;
    let (ctx, now) = (UserContext::system(), jiff::Timestamp::now());
    let grant = async |p: &Pair, patient: Uuid, proxy: Uuid, scopes: &[&str], days: i64| {
        let scopes: Vec<String> = scopes.iter().map(|s| s.to_string()).collect();
        let new = NewAuthority {
            proxy_person_id: proxy,
            relationship: "daughter",
            basis: "patient_consent",
            scopes: &scopes,
            recorded_by: "Reception",
            expires_at: now + patient_administration_system::time::try_days(days).unwrap(),
        };
        proxies(p).grant(patient, &new, now, &ctx).await.unwrap()
    };
    // The patient's own records are merged; then a proxy's.
    for of_patient in [true, false] {
        let p = Pair::new().await;
        let other = Uuid::new_v4();
        let pair = |id: Uuid| if of_patient { (id, other) } else { (other, id) };
        let (a, b) = (pair(p.old), pair(p.new));
        grant(&p, a.0, a.1, &["receive", "cancel"], 20).await;
        grant(&p, b.0, b.1, &["receive", "rebook"], 40).await;
        p.by_webhook().await;
        let live = proxies(&p).for_patient(b.0, false, now, 10).await.unwrap();
        let live: Vec<_> = live.iter().filter(|x| x.proxy_person_id == b.1).collect();
        assert_eq!(live.len(), 1, "{of_patient}");
        assert_eq!(live[0].scopes, ["receive"], "what both allowed");
        assert!(live[0].expires_at < now + patient_administration_system::time::days(21));
        proxies(&p)
            .revoke(live[0].id, "Reception", now, &ctx)
            .await
            .unwrap();
        assert!(
            proxies(&p)
                .authorise(b.0, b.1, "receive", now)
                .await
                .is_err()
        );
        let said = "SELECT count(*) AS n FROM audit_log WHERE action = 'end_duplicate_on_merge' AND entity_type = 'proxy_authority' \
                    AND entity_id IN (SELECT id FROM proxy_authorities WHERE person_id = $1)";
        assert_eq!(p.count(said, vec![b.0.into()]).await, 1);
    }
    // They allowed nothing in common: none is left.
    let p = Pair::new().await;
    let other = Uuid::new_v4();
    grant(&p, p.old, other, &["cancel"], 20).await;
    grant(&p, p.new, other, &["rebook"], 20).await;
    p.by_webhook().await;
    assert!(
        proxies(&p)
            .for_patient(p.new, false, now, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

/// FND-159, FND-177: the audit log is never rewritten, so what was done under a retired number is found by that number.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn after_a_merge_the_disclosures_the_export_and_the_audit_view_hold_both_histories() {
    use patient_administration_system::db::repositories::audit::{AuditLogRepository, UserContext};
    use patient_administration_system::{disclosures, subject_access};
    let _env_guard = ENV_LOCK.lock().await;
    let (first, p) = (Uuid::new_v4(), Pair::new().await);
    let sent = async |person: Uuid, kind: &str| {
        let payload = serde_json::json!({ "person_id": person });
        let to = ["https://partner.test".to_string()];
        assert!(
            disclosures::record(&p.s.db, &payload, "event", kind, &to, Uuid::new_v4())
                .await
                .unwrap()
        );
        AuditLogRepository::log(
            &p.s.db,
            "patient",
            person,
            &format!("read-{kind}"),
            None,
            None,
            &UserContext::system(),
        )
        .await
        .unwrap();
    };
    sent(first, "First").await;
    sent(p.old, "Second").await;
    sent(p.new, "Third").await;
    // Two merges, one after the other.
    webhook(&p.s, "person", first, p.old).await;
    webhook(&p.s, "person", p.old, p.new).await;

    let log = disclosures::list(&p.s.db, p.new, 50)
        .await
        .unwrap()
        .to_string();
    let export = subject_access::export(&p.s.db, p.new, vec![])
        .await
        .unwrap()["tables"]
        .to_string();
    let app = patient_administration_system::api::rest::router(p.s.clone());
    let uri = format!("/api/patients/{}/audit/local?limit=50", p.new);
    let view = app
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let view = body_json(view).await.to_string();
    for kind in ["First", "Second", "Third"] {
        assert!(log.contains(kind), "disclosures: {kind}");
        assert!(export.contains(&format!("read-{kind}")), "export: {kind}");
        assert!(view.contains(&format!("read-{kind}")), "audit view: {kind}");
    }
}

/// FND-179: a parent whose record was merged was still named, by the old id, as the holder of a child's policy.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_merged_policy_holder_is_named_by_the_new_id() {
    let _env_guard = ENV_LOCK.lock().await;
    let p = Pair::new().await;
    let child = Uuid::new_v4();
    p.run(
        "INSERT INTO coverages (id, person_id, subscriber_id, status, kind, payor_name, policy_number, relationship, start_date) \
         VALUES (gen_random_uuid(), $1, $2, 'active', 'insurance', 'Payor', 'P-9', 'child', '2026-01-01')",
        vec![child.into(), p.old.into()],
    )
    .await;
    p.by_webhook().await;
    let sql = "SELECT count(*) AS n FROM coverages WHERE person_id = $1 AND subscriber_id = $2";
    assert_eq!(p.count(sql, vec![child.into(), p.new.into()]).await, 1);
}
