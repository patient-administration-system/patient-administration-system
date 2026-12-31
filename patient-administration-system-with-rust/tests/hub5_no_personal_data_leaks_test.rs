//! HUB-5, NFR-33: personal data never reaches a log line or an error response. Needs PostgreSQL:
//! `cargo test -- --ignored`.
//!
//! A marker stands in for personal data. It is sent where a sender puts a patient's identifier, name or other
//! values, down every error path these reach: HL7 v2 messages that cannot be parsed or processed, and REST and
//! FHIR bodies that are refused. The marker must come back in no response body and appear in no log line
//! (everything at TRACE is captured).
mod common;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use patient_administration_system::api::fhir::fhir_router;
use patient_administration_system::api::rest::AppState;
use patient_administration_system::streaming::InMemoryEventPublisher;
use patient_administration_system::upstream::{StubPersonClient, StubWorkerClient};
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use tower::ServiceExt;

const NEEDLE: &str = "NEEDLE7391";

/// Every log line of this test binary.
fn logs() -> &'static Arc<Mutex<Vec<u8>>> {
    static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOGS.get_or_init(|| {
        let buf: Arc<Mutex<Vec<u8>>> = Arc::default();
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || Capture(writer.clone()))
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        buf
    })
}

struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The REST and FHIR routes with the request log around them, as the server mounts them.
fn whole_app(state: &AppState) -> axum::Router {
    patient_administration_system::observability::with_request_telemetry(
        patient_administration_system::api::rest::router(state.clone())
            .merge(fhir_router(state.clone())),
    )
}

/// What has been logged so far.
fn logged() -> String {
    String::from_utf8_lossy(&logs().lock().unwrap()).into_owned()
}

/// Every log line with the marker in it.
fn marked_lines() -> Vec<String> {
    let marked = |l: &&str| l.contains(NEEDLE);
    logged().lines().filter(marked).map(str::to_owned).collect()
}

async fn call(
    state: &AppState,
    method: &str,
    path: &str,
    content_type: &str,
    body: String,
) -> String {
    let resp = whole_app(state)
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", content_type)
                .header("x-user-id", "hub5-test")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    format!(
        "{status} {}",
        String::from_utf8_lossy(&to_bytes(resp.into_body(), 1 << 20).await.unwrap())
    )
}

fn msh(t: &str) -> String {
    format!(
        "MSH|^~\\&|EMR|WARDS|PAS|HOSP|20261117120000||{t}|HUB5-{}|P|2.5\r",
        uuid::Uuid::new_v4().simple()
    )
}

fn pid() -> String {
    format!("PID|1||{NEEDLE}^^^HOSP^MR||{NEEDLE}^{NEEDLE}||19900115|F|||{NEEDLE} Street^^Town\r")
}

type Case = (&'static str, String, &'static str, String, &'static str);

/// What is sent (method, path, media type, body), and what must be in the answer. That text is written only where the
/// path in question ends, so it shows that the marker got there.
fn cases() -> Vec<Case> {
    let hl7 = "application/hl7-v2";
    let json = "application/json";
    let get_path = format!("/api/appointments/{NEEDLE}");
    let book = format!("/api/slots/{}/book", uuid::Uuid::new_v4());
    let cases: Vec<(&'static str, &str, &'static str, String, &'static str)> = vec![
        // HL7 v2: will not parse; does not start with MSH; segments before MSH in a batch.
        (
            "POST",
            "/api/hl7/v2/admit",
            hl7,
            format!("{NEEDLE} not a message"),
            "the first segment is not MSH",
        ),
        (
            "POST",
            "/api/hl7/v2/admit",
            hl7,
            format!("PID|1||{NEEDLE}\r"),
            "the first segment is not MSH",
        ),
        (
            "POST",
            "/api/hl7/v2/batch",
            hl7,
            format!("BHS|^~\\&|E|F|P|H|20261117\rPID|{NEEDLE}\rBTS|0\r"),
            "a segment appears before any MSH",
        ),
        // An admission to a bed that does not exist, named by the marker.
        (
            "POST",
            "/api/hl7/v2/admit",
            hl7,
            format!("{}{}PV1|1|I|W^R^{NEEDLE}\r", msh("ADT^A01"), pid()),
            "bed in PV1-3.3 not found",
        ),
        // A transfer, a discharge and an update for a patient with no admission.
        (
            "POST",
            "/api/hl7/v2/transfer",
            hl7,
            format!("{}{}PV1|1|I|W^R^{NEEDLE}\r", msh("ADT^A02"), pid()),
            "bed in PV1-3.3 not found",
        ),
        (
            "POST",
            "/api/hl7/v2/discharge",
            hl7,
            format!("{}{}PV1|1|I\r", msh("ADT^A03"), pid()),
            "no open admission for person",
        ),
        // A merge whose source patient is the marker.
        (
            "POST",
            "/api/hl7/v2/merge",
            hl7,
            format!("{}{}MRG|{NEEDLE}-OLD^^^HOSP^MR\r", msh("ADT^A40"), pid()),
            "patient in MRG-1 not found",
        ),
        // A schedule change for an appointment the marker names.
        (
            "POST",
            "/api/hl7/v2/schedule-modify",
            hl7,
            format!("{}SCH|{NEEDLE}|{NEEDLE}\r{}", msh("SIU^S14"), pid()),
            "appointment in SCH-1 not found",
        ),
        // A charge whose amount is the marker.
        (
            "POST",
            "/api/hl7/v2/dft",
            hl7,
            format!(
                "{}EVN|P03\r{}PV1|1|O\rFT1|1|||20261117||CG|X1^Charge|Desc||1|{NEEDLE}^GBP\r",
                msh("DFT^P03"),
                pid()
            ),
            "amount is not a number",
        ),
        // A type the PAS does not handle.
        (
            "POST",
            "/api/hl7/v2/admit",
            hl7,
            format!("{}{}", msh("ORU^R01"), pid()),
            "MSH-9 does not match this path",
        ),
        // REST: values of the wrong type and shape.
        (
            "POST",
            book.as_str(),
            json,
            format!(r#"{{"person_id":"{NEEDLE}"}}"#),
            "422 Un",
        ),
        (
            "POST",
            book.as_str(),
            json,
            format!(r#"{{"person_id":{{"{NEEDLE}":1}}}}"#),
            "422 Un",
        ),
        (
            "POST",
            book.as_str(),
            json,
            format!("{{{NEEDLE}"),
            "400 Bad",
        ),
        ("GET", get_path.as_str(), json, String::new(), "400 Bad"),
        // FHIR: a reference that is not one, and a body that is not JSON.
        (
            "POST",
            "/fhir/r4/Appointment/$book",
            "application/fhir+json",
            format!(
                r#"{{"resourceType":"Parameters","parameter":[{{"name":"appointment-reference","valueReference":{{"reference":"Appointment/{NEEDLE}"}}}},{{"name":"comment","valueString":"{NEEDLE}"}}]}}"#
            ),
            "must be a reference like",
        ),
        (
            "POST",
            "/fhir/r4/Appointment/$book",
            "application/fhir+json",
            NEEDLE.to_string(),
            "could not be read",
        ),
        (
            "POST",
            "/fhir",
            "application/fhir+json",
            format!(
                r#"{{"resourceType":"Bundle","type":"transaction","entry":[{{"resource":{{"resourceType":"{NEEDLE}"}}}}]}}"#
            ),
            "501 Not",
        ),
        // An address that is no route, and one that a person's name has got into.
        (
            "GET",
            "/api/NEEDLE7391/appointments",
            json,
            String::new(),
            "404 Not",
        ),
        (
            "PUT",
            "/api/noshow/rollout/NEEDLE7391",
            json,
            "{}".into(),
            "422 Un",
        ),
    ];
    cases
        .into_iter()
        .map(|(method, path, kind, body, expected)| {
            (method, path.to_string(), kind, body, expected)
        })
        .collect()
}

/// Send each case; what came back with the marker in it, or without the text expected.
async fn problems(state: &AppState, cases: Vec<Case>) -> Vec<String> {
    let mut problems = Vec::new();
    for (method, path, kind, body, expected) in cases {
        let before = logged().len();
        let answer = call(state, method, &path, kind, body).await;
        if answer.contains(NEEDLE) {
            problems.push(format!("{method} {path} answered: {answer}"));
        }
        if !answer.contains(expected) {
            problems.push(format!("{method} {path}: no {expected:?} in {answer}"));
        }
        // The request log was on, and has this request.
        let log = logged()[before..].to_string();
        if !log.contains("finished processing request")
            || !log.contains(&format!("method={method}"))
        {
            problems.push(format!("{method} {path} is not in the log: {log}"));
        }
    }
    problems.extend(marked_lines().into_iter().map(|l| format!("log: {l}")));
    problems
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_marker_reaches_no_response_and_no_log_line() {
    logs();
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(StubPersonClient::new()));
    // The refusals about a stay or a booking are for a patient who is known (FR-288).
    let add = format!("{}{}", msh("ADT^A28"), pid());
    let known = call(
        &state,
        "POST",
        "/api/hl7/v2/patient",
        "application/hl7-v2",
        add,
    )
    .await;
    assert!(known.contains("created person"), "{known}");
    let problems = problems(&state, cases()).await;
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// A sender can put identifying text even in the file type, the action or the room code.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_master_file_refusal_names_the_field_without_echoing_its_value() {
    logs();
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_worker_client(Arc::new(StubWorkerClient::new()));
    let mut cases = Vec::new();
    for (path, trigger, file, row) in [
        ("mfn-staff", "MFN^M02", "PRA", "STF|S1||Jones^Ada"),
        ("mfn-location", "MFN^M05", "LOC", "LOC|^Room^Bed"),
    ] {
        for (kind, action, field) in [(NEEDLE, "MAD", "MFI-1"), (file, NEEDLE, "MFE-1")] {
            cases.push((
                "POST",
                format!("/api/hl7/v2/{path}"),
                "application/hl7-v2",
                format!(
                    "{}MFI|{kind}|||UPD|AL\rMFE|{action}|||S1\r{row}\r",
                    msh(trigger)
                ),
                field,
            ));
        }
    }
    cases.push((
        "POST",
        "/api/hl7/v2/mfn-location".to_owned(),
        "application/hl7-v2",
        format!(
            "{}MFI|LOC|||UPD|AL\rMFE|MAD|||B1\rLOC|^{NEEDLE}^B1\r",
            msh("MFN^M05")
        ),
        "LOC-1.2",
    ));
    let problems = problems(&state, cases).await;
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The database refuses every statement: the values that were in them are in no answer and no log line.
#[tokio::test]
async fn a_database_fault_puts_no_value_in_an_answer_or_the_log() {
    logs();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy(&format!("postgres://pas:{NEEDLE}@localhost:5432/pas"))
        .unwrap();
    pool.close().await;
    let state = AppState::new(pool, Arc::new(InMemoryEventPublisher::new()))
        .with_person_client(Arc::new(StubPersonClient::new()));
    let id = uuid::Uuid::new_v4();
    let now = "2026-12-01T00:00:00Z";
    let json = "application/json";
    let failed = "Database error (reference";
    let cases = vec![
        (
            "POST",
            "/api/hl7/v2/admit".into(),
            "application/hl7-v2",
            format!("{}{}PV1|1|I|W^R^{NEEDLE}\r", msh("ADT^A01"), pid()),
            "internal error; send again",
        ),
        (
            "POST",
            "/api/referrals".into(),
            json,
            format!(r#"{{"person_id":"{id}","target_service":"{NEEDLE}","source":"gp"}}"#),
            failed,
        ),
        (
            "POST",
            "/api/facilities".into(),
            json,
            format!(
                r#"{{"id":"{id}","name":"{NEEDLE}","code":"{NEEDLE}","address":{{"line1":"{NEEDLE}"}},"active":true,"created_at":"{now}","updated_at":"{now}"}}"#
            ),
            failed,
        ),
        (
            "GET",
            format!("/fhir/Observation?encounter=Encounter/{id}&_tag={NEEDLE}"),
            json,
            String::new(),
            failed,
        ),
    ];
    let problems = problems(&state, cases).await;
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(logged().contains("error text withheld from the caller"));
}

/// The HL7 listener: a message refused, one that will not parse, and a connection that is not MLLP.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_hl7_listener_logs_no_value_and_answers_none() {
    use patient_administration_system::hl7v2::{MllpServer, mllp};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    logs();
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(StubPersonClient::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = MllpServer::new(whole_app(&state));
    tokio::spawn(async move { server.serve_listener(listener).await });
    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    for (message, expected) in [
        (
            format!("{}{}PV1|1|I|W^R^{NEEDLE}\r", msh("ADT^A01"), pid()),
            "bed in PV1-3.3 not found",
        ),
        (format!("{}{}", msh("ZZZ^Z01"), pid()), "MSA|A"),
        (format!("{NEEDLE} not a message"), "MSA|A"),
    ] {
        mllp::write_frame(&mut socket, message.as_bytes())
            .await
            .unwrap();
        let ack = mllp::read_frame(&mut socket).await.unwrap().unwrap();
        let ack = String::from_utf8(ack).unwrap();
        assert!(ack.contains(expected), "{ack}");
        assert!(!ack.contains("MSA|AA"), "{ack}");
        assert!(!ack.contains(NEEDLE), "{ack}");
    }
    let mut stray = tokio::net::TcpStream::connect(address).await.unwrap();
    stray.write_all(NEEDLE.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = stray.read_to_end(&mut answer).await;
    assert!(answer.is_empty(), "{answer:?}");
    let log = logged();
    assert!(log.contains("new MLLP connection from"), "{log}");
    assert!(log.contains("not MLLP; closed"), "{log}");
    assert_eq!(marked_lines(), Vec::<String>::new());
}

/// A dead letter says which receiver refused and how, not what was in the event, in the receiver's answer or in the
/// path of its address.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_dead_letter_describes_no_value() {
    use patient_administration_system::db::row::RowExt;
    use patient_administration_system::db::sql::{Conn, Stmt};
    use patient_administration_system::streaming::{
        EventPublisher, WebhookEventPublisher, dispatcher,
    };
    logs();
    let refuses = || async { (axum::http::StatusCode::BAD_REQUEST, format!("bad {NEEDLE}")) };
    let app = axum::Router::new().route("/{token}", axum::routing::post(refuses));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/{NEEDLE}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let wait = std::time::Duration::from_secs(5);
    let publisher: Arc<dyn EventPublisher> =
        Arc::new(WebhookEventPublisher::new(&url, None, wait).unwrap());
    let db = common::build_state(&common::database_url().unwrap())
        .await
        .db;
    // Dated 1999, so that it is the first in a shared database and the only one this tick settles.
    let id = uuid::Uuid::new_v4();
    db.run(Stmt::new(
        "INSERT INTO outbox_events (id, event_type, payload, published, at, retry_count) \
         VALUES ($1, 'Hub5Test', jsonb_build_object('person_id', $1::text, 'name', $2::text), false, '1999-01-01', 0)",
        [id.into(), NEEDLE.into()],
    ))
    .await
    .unwrap();
    dispatcher::tick_with_limit(&db, &publisher, 10, 1)
        .await
        .unwrap();
    let row = db
        .one(Stmt::new(
            "DELETE FROM outbox_dead_letters WHERE original_id = $1 RETURNING last_error",
            [id.into()],
        ))
        .await
        .unwrap()
        .expect("dead-lettered");
    let why: String = row.col("last_error").unwrap();
    assert!(why.contains("returned 400"), "{why}");
    assert!(!why.contains(NEEDLE), "{why}");
    assert!(logged().contains("dead-lettered at once"));
    assert_eq!(marked_lines(), Vec::<String>::new());
}

/// FND-33: the error of a failed call to person-service held its address, with the search or the patient's number in it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_search_reaches_no_log_line_while_person_service_is_down() {
    use patient_administration_system::upstream::HttpPersonClient;
    let logs = logs();
    let client = HttpPersonClient::new(
        "http://127.0.0.1:1".into(),
        std::time::Duration::from_secs(2),
        None,
    )
    .unwrap();
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(client));
    for path in [
        format!("/api/patients/search?q={NEEDLE}&family={NEEDLE}"),
        "/fhir/Patient?_count=1".to_string(),
    ] {
        let answer = call(&state, "GET", &path, "application/json", String::new()).await;
        assert!(answer.starts_with('5'), "{path}: {answer}");
        assert!(!answer.contains(NEEDLE), "{path}: {answer}");
    }
    // Unsupported filters must be refused without returning all patients or naming the search.
    let path = format!("/fhir/Patient?name={NEEDLE}&identifier={NEEDLE}");
    let answer = call(&state, "GET", &path, "application/json", String::new()).await;
    assert!(answer.starts_with("400"), "{answer}");
    assert!(!answer.contains(NEEDLE));
    let text = String::from_utf8_lossy(&logs.lock().unwrap()).into_owned();
    let leaks: Vec<&str> = text.lines().filter(|l| l.contains(NEEDLE)).collect();
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
    assert!(text.contains("transport: "), "the failure itself is logged");
}

/// PA-02: the log-only senders a development deployment switches on record that a message went, never to whom
/// or what it said.
#[tokio::test]
async fn the_log_only_senders_log_no_recipient_subject_or_text() {
    use patient_administration_system::communication::{
        LogMessageSender, LogSmsProvider, MessageSender, SmsProvider,
    };
    let buf = logs().clone();
    LogMessageSender { channel: "email" }
        .send(
            &format!("{NEEDLE}@example.org"),
            &format!("Subject {NEEDLE}"),
            &format!("Body {NEEDLE}"),
        )
        .await
        .unwrap();
    LogSmsProvider
        .send(&format!("+4477009{NEEDLE}"), &format!("Text {NEEDLE}"))
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&buf.lock().unwrap()).to_string();
    assert!(
        text.contains("message dispatched (log-only)"),
        "the sender still says it ran: {text}"
    );
    assert!(text.contains("SMS dispatched (LogSmsProvider)"), "{text}");
    assert!(!text.contains(NEEDLE), "personal data in the log: {text}");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn carrier_diagnostics_stay_out_of_failure_logs_and_audit() {
    use patient_administration_system::communication::{MessageSender, reminders::ReminderService};
    use patient_administration_system::db::repositories::audit::UserContext;
    use patient_administration_system::db::sql::{Conn, Stmt};
    use patient_administration_system::models::communication::{DeliveryChannel, LetterStatus};
    use patient_administration_system::upstream::Person;
    struct Refuse;
    #[async_trait::async_trait]
    impl MessageSender for Refuse {
        async fn send(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> patient_administration_system::Result<()> {
            Err(patient_administration_system::Error::Streaming(
                NEEDLE.into(),
            ))
        }
    }
    let _ = logs();
    let id = uuid::Uuid::new_v4();
    let stub = Arc::new(StubPersonClient::new());
    let contact = serde_json::json!({
        "name": {"given": "Ada"},
        "telecom": [{"system": "email", "value": format!("{id}@example.test")}]
    });
    stub.insert(Person {
        id,
        data: contact.as_object().unwrap().clone(),
    });
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(stub)
        .with_sender(DeliveryChannel::Email, Arc::new(Refuse));
    let tpl = ReminderService::new(state.db.clone(), state.communication.clone())
        .ensure_default_template()
        .await
        .unwrap();
    let letter = state
        .communication
        .generate_letter(
            tpl.id,
            id,
            None,
            DeliveryChannel::Email,
            serde_json::json!({"appointment":{"when":"Tuesday","start":"2026-11-03T09:30:00Z"}}),
            &UserContext::system(),
        )
        .await
        .unwrap();
    assert_eq!(letter.status, LetterStatus::Failed);
    assert!(logged().contains("sender_error"));
    assert!(marked_lines().is_empty());
    let row = state
        .db
        .one(Stmt::new(
            "SELECT 1 FROM audit_log a WHERE entity_id = $1 AND action = 'send_email_failed' \
             AND row_to_json(a)::text NOT LIKE $2",
            [letter.id.into(), format!("%{NEEDLE}%").into()],
        ))
        .await
        .unwrap();
    assert!(row.is_some());
}
