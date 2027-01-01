//! The HL7 v2 "change" endpoints (pre-admit, cancel, leave, update, delete, merge) answer every message with an
//! ACK, and answer `AE` rather than failing when the message lacks what the change needs. Needs PostgreSQL:
//! `cargo test -- --ignored`. The admit path and the resend rules are in `hub2_hl7_dedupe_test.rs`.
use crate::common;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::hl7v2::{SegmentRead, parse_message};
use patient_administration_system::upstream::StubPersonClient;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const CHANGES: [(&str, &str); 13] = [
    ("pre-admit", "A05"),
    ("cancel-pre-admit", "A38"),
    ("change-to-inpatient", "A06"),
    ("change-to-outpatient", "A07"),
    ("update", "A08"),
    ("update-person", "A31"),
    ("cancel-admit", "A11"),
    ("cancel-transfer", "A12"),
    ("cancel-discharge", "A13"),
    ("leave-start", "A21"),
    ("leave-end", "A22"),
    ("delete-patient", "A23"),
    ("merge", "A40"),
];

struct World {
    s: AppState,
    sender: String,
    bed_code: String,
    mrn: String,
    room: Uuid,
}

async fn world() -> World {
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(StubPersonClient::new()));
    let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
    let (fac, ward, room, bed) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let bed_code = format!("BED-{tag}");
    for (sql, binds) in [
        (
            "INSERT INTO facilities (id, name, code, address, active, created_at, updated_at) VALUES ($1,$2,$3,'{}'::jsonb,true,now(),now())",
            vec![
                fac.into(),
                format!("chg-{tag}").into(),
                format!("F{tag}").into(),
            ],
        ),
        (
            "INSERT INTO wards (id, facility_id, name, code, capacity, active, created_at, updated_at) VALUES ($1,$2,$3,$4,2,true,now(),now())",
            vec![
                ward.into(),
                fac.into(),
                format!("W{tag}").into(),
                format!("W{tag}").into(),
            ],
        ),
        (
            "INSERT INTO rooms (id, ward_id, name, code, active, created_at, updated_at) VALUES ($1,$2,$3,$4,true,now(),now())",
            vec![
                room.into(),
                ward.into(),
                "r".into(),
                format!("R{tag}").into(),
            ],
        ),
        (
            "INSERT INTO beds (id, room_id, name, code, status, created_at, updated_at) VALUES ($1,$2,$3,$4,'available',now(),now())",
            vec![bed.into(), room.into(), "b".into(), bed_code.clone().into()],
        ),
    ] {
        s.db.run(Stmt::new(sql, binds)).await.unwrap();
    }
    World {
        s,
        sender: format!("EMR-{tag}"),
        bed_code,
        mrn: format!("MRN-{tag}"),
        room,
    }
}

/// A message of `event`, with or without a PID and a bed.
fn message(w: &World, event: &str, pid: bool, bed: bool) -> String {
    let mut m = format!(
        "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||ADT^{event}|{}|P|2.5\rEVN|{event}|20261116120000\r",
        w.sender,
        Uuid::new_v4().simple()
    );
    if pid {
        m += &format!("PID|1||{}^^^HOSP^MR||Lovelace^Ada||19900115|F\r", w.mrn);
    }
    if event == "A40" {
        m += &format!("MRG|OLD-{}^^^HOSP^MR\r", w.mrn);
    }
    if bed {
        m += &format!("PV1|1|I|^^{}\r", w.bed_code);
    }
    m
}

async fn post(w: &World, path: &str, body: &str) -> String {
    let resp = patient_administration_system::api::rest::router(w.s.clone())
        .oneshot(
            Request::post(path)
                .header("content-type", "application/hl7-v2")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    String::from_utf8(to_bytes(resp.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
}

fn person(ack: &str) -> Uuid {
    let why = parse_message(ack).unwrap().segment("MSA").unwrap().raw(3);
    why.split_once("person ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("no person in {ack}"))
}

/// MSA-1 of the ACK in `text`, or the text itself when there is none.
fn code(text: &str) -> String {
    let line = text
        .split('\r')
        .find(|l| l.starts_with("MSA|"))
        .unwrap_or(text);
    parse_message(&format!("MSH|^~\\&|X\r{line}\r"))
        .ok()
        .and_then(|m| m.segment("MSA").map(|s| s.raw(1)))
        .unwrap_or_else(|| text.to_string())
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_change_endpoint_acknowledges_a_whole_message_and_a_bare_one() {
    let w = world().await;
    for (path, event) in CHANGES {
        let url = format!("/api/hl7/v2/{path}");
        for (pid, bed) in [(true, true), (true, false), (false, false)] {
            let ack = post(&w, &url, &message(&w, event, pid, bed)).await;
            let c = code(&ack);
            assert!(
                ["AA", "AE", "AR", "CA", "CE", "CR"].contains(&c.as_str()),
                "{path} pid={pid} bed={bed}: {ack:?}"
            );
        }
        // Not HL7 at all: still an answer, never an empty one.
        assert!(!post(&w, &url, "not hl7").await.is_empty(), "{path}");
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_pre_admission_needs_a_bed_that_exists() {
    let w = world().await;
    let none = post(
        &w,
        "/api/hl7/v2/pre-admit",
        &message(&w, "A05", true, false),
    )
    .await;
    assert_eq!(code(&none), "AE", "{none:?}");
    let mut unknown = message(&w, "A05", true, false);
    unknown += "PV1|1|I|W^R^NO-SUCH-BED\r";
    let ack = post(&w, "/api/hl7/v2/pre-admit", &unknown).await;
    assert_eq!(code(&ack), "AE", "{ack:?}");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_pre_admission_is_taken_and_can_be_cancelled() {
    let w = world().await;
    let ok = post(&w, "/api/hl7/v2/pre-admit", &message(&w, "A05", true, true)).await;
    assert_eq!(code(&ok), "AA", "{ok:?}");
    let cancel = post(
        &w,
        "/api/hl7/v2/cancel-pre-admit",
        &message(&w, "A38", true, true),
    )
    .await;
    assert!(["AA", "AE"].contains(&code(&cancel).as_str()), "{cancel:?}");
}

/// Another available bed in the world's room.
async fn another_bed(w: &World) -> String {
    let code = format!("BED-{}", &Uuid::new_v4().simple().to_string()[..10]);
    w.s.db
        .run(Stmt::new(
            "INSERT INTO beds (id, room_id, name, code, status, created_at, updated_at) VALUES ($1,$2,$3,$4,'available',now(),now())",
            vec![Uuid::new_v4().into(), w.room.into(), "b".into(), code.clone().into()],
        ))
        .await
        .unwrap();
    code
}

/// `event` for the world's person in `bed`.
fn in_bed(w: &World, event: &str, bed: &str) -> String {
    let mut m = message(w, event, true, false);
    m += &format!("PV1|1|I|^^{bed}\r");
    m
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_admission_can_be_left_updated_moved_discharged_and_taken_back() {
    let w = world().await;
    let b2 = another_bed(&w).await;
    let steps: [(&str, &str, &str, &str); 9] = [
        ("admit", "A01", &w.bed_code, "AA"),
        ("leave-start", "A21", &w.bed_code, "AA"),
        ("leave-end", "A22", &w.bed_code, "AA"),
        ("update", "A08", &w.bed_code, "AA"),
        ("transfer", "A02", &b2, "AA"),
        ("cancel-transfer", "A12", &b2, "AA"),
        ("discharge", "A03", &b2, "AA"),
        ("cancel-discharge", "A13", &b2, "AA"),
        ("cancel-admit", "A11", &b2, "AA"),
    ];
    for (path, event, bed, want) in steps {
        let ack = post(&w, &format!("/api/hl7/v2/{path}"), &in_bed(&w, event, bed)).await;
        assert_eq!(code(&ack), want, "{path}: {ack:?}");
    }
    // Nothing is open any more.
    for (path, event) in [
        ("cancel-admit", "A11"),
        ("leave-start", "A21"),
        ("change-to-outpatient", "A07"),
    ] {
        let ack = post(
            &w,
            &format!("/api/hl7/v2/{path}"),
            &in_bed(&w, event, &w.bed_code),
        )
        .await;
        assert_eq!(code(&ack), "AE", "{path} with no open admission: {ack:?}");
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_pre_admission_is_cancelled_and_an_outpatient_is_promoted_and_returned() {
    let w = world().await;
    let bed = another_bed(&w).await;
    let pre = post(&w, "/api/hl7/v2/pre-admit", &in_bed(&w, "A05", &bed)).await;
    assert_eq!(code(&pre), "AA", "{pre:?}");
    let cancel = post(&w, "/api/hl7/v2/cancel-pre-admit", &in_bed(&w, "A38", &bed)).await;
    assert_eq!(code(&cancel), "AA", "{cancel:?}");

    // Promoting needs an outpatient encounter to promote.
    let early = post(
        &w,
        "/api/hl7/v2/change-to-inpatient",
        &in_bed(&w, "A06", &bed),
    )
    .await;
    assert_eq!(code(&early), "AE", "no outpatient yet: {early:?}");
    let mut reg = message(&w, "A04", true, false);
    reg += "PV1|1|O\r";
    let reg = post(&w, "/api/hl7/v2/register", &reg).await;
    assert_eq!(code(&reg), "AA", "{reg:?}");
    let inpatient = post(
        &w,
        "/api/hl7/v2/change-to-inpatient",
        &in_bed(&w, "A06", &bed),
    )
    .await;
    assert_eq!(code(&inpatient), "AA", "{inpatient:?}");
    let outpatient = post(
        &w,
        "/api/hl7/v2/change-to-outpatient",
        &in_bed(&w, "A07", &bed),
    )
    .await;
    assert_eq!(code(&outpatient), "AA", "{outpatient:?}");
    // Each path is sent its own trigger: another one is refused before it is read (DEV-4).
    for (path, trigger) in [
        ("change-to-inpatient", "A06"),
        ("pre-admit", "A05"),
        ("cancel-pre-admit", "A38"),
    ] {
        let none = post(
            &w,
            &format!("/api/hl7/v2/{path}"),
            &message(&w, trigger, true, false),
        )
        .await;
        assert_eq!(code(&none), "AE", "{path} without a bed: {none:?}");
        let unknown = post(
            &w,
            &format!("/api/hl7/v2/{path}"),
            &in_bed(&w, trigger, "NO-SUCH-BED"),
        )
        .await;
        assert_eq!(code(&unknown), "AE", "{path} unknown bed: {unknown:?}");
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn merging_two_records_and_a_delete_message_that_deletes_nobody() {
    let w = world().await;
    // The record to merge away exists under its own MRN.
    let old = format!("OLD-{}", w.mrn);
    let old_pid = format!(
        "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||ADT^A04|{}|P|2.5\rEVN|A04|20261116120000\rPID|1||{old}^^^HOSP^MR||Lovelace^Ada||19900115|F\rPV1|1|O\r",
        w.sender,
        Uuid::new_v4().simple()
    );
    let reg = post(&w, "/api/hl7/v2/register", &old_pid).await;
    assert_eq!(code(&reg), "AA", "{reg:?}");
    let merge = post(&w, "/api/hl7/v2/merge", &message(&w, "A40", true, false)).await;
    assert!(["AA", "AE"].contains(&code(&merge).as_str()), "{merge:?}");
    // FND-150: HL7 deletes a visit with A23 and a person with A29, so A23 must not cost anybody their record.
    let before = people(&w).await;
    assert!(!before.is_empty());
    let gone = post(
        &w,
        "/api/hl7/v2/delete-patient",
        &message(&w, "A23", true, false),
    )
    .await;
    assert_eq!(code(&gone), "AE", "{gone:?}");
    assert!(gone.contains("A23 deletes nothing"), "{gone:?}");
    assert_eq!(people(&w).await.len(), before.len());
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_basic_adt_endpoints_refuse_what_they_cannot_act_on() {
    let w = world().await;
    let head = |event: &str| {
        format!(
            "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||ADT^{event}|{}|P|2.5\r",
            w.sender,
            Uuid::new_v4().simple()
        )
    };
    let pid = format!("PID|1||{}^^^HOSP^MR||Lovelace^Ada||19900115|F\r", w.mrn);
    for (path, event) in [
        ("patient", "A28"),
        ("admit", "A01"),
        ("transfer", "A02"),
        ("discharge", "A03"),
        ("register", "A04"),
    ] {
        let url = format!("/api/hl7/v2/{path}");
        // Not HL7 at all: rejected, not accepted.
        let junk = post(&w, &url, "not hl7").await;
        assert_eq!(code(&junk), "AR", "{path}: {junk:?}");
        // No PID.
        let no_pid = post(
            &w,
            &url,
            &format!("{}PV1|1|I|^^{}\r", head(event), w.bed_code),
        )
        .await;
        assert_eq!(code(&no_pid), "AE", "{path} without PID: {no_pid:?}");
    }
    for (path, event) in [("admit", "A01"), ("transfer", "A02")] {
        let url = format!("/api/hl7/v2/{path}");
        // No PV1 where a bed is needed (a registration defaults to an outpatient).
        let no_pv1 = post(&w, &url, &format!("{}{pid}", head(event))).await;
        assert_eq!(code(&no_pv1), "AE", "{path} without PV1: {no_pv1:?}");
    }
    for (path, event) in [("admit", "A01"), ("transfer", "A02")] {
        let url = format!("/api/hl7/v2/{path}");
        let no_bed = post(&w, &url, &format!("{}{pid}PV1|1|I\r", head(event))).await;
        assert_eq!(code(&no_bed), "AE", "{path} without a bed: {no_bed:?}");
        let unknown = post(
            &w,
            &url,
            &format!("{}{pid}PV1|1|I|W^R^NO-SUCH-BED\r", head(event)),
        )
        .await;
        assert_eq!(
            code(&unknown),
            "AE",
            "{path} with an unknown bed: {unknown:?}"
        );
    }
    // A new person by A28 is created, then matched the second time.
    let first = post(&w, "/api/hl7/v2/patient", &format!("{}{pid}", head("A28"))).await;
    assert_eq!(code(&first), "AA", "{first:?}");
    let second = post(&w, "/api/hl7/v2/patient", &format!("{}{pid}", head("A28"))).await;
    assert_eq!(code(&second), "AA", "{second:?}");
    assert!(second.contains("matched existing"), "{second:?}");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn without_a_person_service_the_endpoints_say_so() {
    let mut w = world().await;
    // A state with no person client: nothing can be resolved from a PID.
    w.s = common::build_state(&common::database_url().unwrap()).await;
    let pid = format!("PID|1||{}^^^HOSP^MR||Lovelace^Ada||19900115|F\r", w.mrn);
    let msg = |event: &str| {
        format!(
            "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||ADT^{event}|{}|P|2.5\r{pid}PV1|1|I|^^{}\r",
            w.sender,
            Uuid::new_v4().simple(),
            w.bed_code
        )
    };
    // Every endpoint that resolves a PID, the movements and each change.
    let movements = [
        ("patient", "A28"),
        ("admit", "A01"),
        ("transfer", "A02"),
        ("discharge", "A03"),
        ("register", "A04"),
    ];
    for (path, event) in movements.iter().chain(CHANGES.iter()) {
        let ack = post(&w, &format!("/api/hl7/v2/{path}"), &msg(event)).await;
        assert_eq!(code(&ack), "AE", "{path}: {ack:?}");
        assert!(
            ack.contains("PERSON_SERVICE_URL") || ack.contains("person"),
            "{path}: {ack:?}"
        );
    }
}

/// What an answer says, without the ids and the codes that differ from one world to the next.
fn without_names(w: &World, text: &str) -> String {
    text.replace(&w.mrn, "MRN")
        .replace(&w.bed_code, "BED")
        .split_inclusive([' ', '=', '^'])
        .map(|word| {
            let bare = word.trim_end_matches([' ', '=', '^']);
            if bare.parse::<Uuid>().is_ok() {
                "ID ".to_string()
            } else {
                word.to_string()
            }
        })
        .collect()
}

/// FND-227: an admission, a move and a discharge in a batch do what each does alone. If the batch took a move for a
/// discharge, the patient would lose their bed.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_batch_admits_moves_and_discharges() {
    let w = world().await;
    let second = another_bed(&w).await;
    let patient_in = async |bed: &str| {
        let row = w.s.db.one(Stmt::new(
            "SELECT count(*) AS n FROM bed_assignments a JOIN beds b ON b.id = a.bed_id WHERE b.code = $1 AND a.released_at IS NULL",
            [bed.into()],
        ));
        row.await.unwrap().unwrap().col::<i64>("n").unwrap()
    };
    for (event, bed, first_and_second) in [
        ("A01", &w.bed_code, (1, 0)),
        ("A02", &second, (0, 1)),
        ("A03", &second, (0, 0)),
    ] {
        let batch = format!(
            "BHS|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||||B-{}\r{}BTS|1\r",
            w.sender,
            Uuid::new_v4().simple(),
            in_bed(&w, event, bed)
        );
        let ack = post(&w, "/api/hl7/v2/batch", &batch).await;
        assert_eq!(code(&ack), "AA", "{event}: {ack:?}");
        let now = (patient_in(&w.bed_code).await, patient_in(&second).await);
        assert_eq!(now, first_and_second, "{event}");
    }
}

/// PV1-2 says whether a registration is an emergency; anything else, or no PV1, is an outpatient.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_registration_is_an_emergency_only_when_pv1_says_so() {
    for (pv1, class) in [
        ("PV1|1|E\r", "emergency"),
        ("PV1|1|O\r", "outpatient"),
        ("", "outpatient"),
    ] {
        let w = world().await;
        let sent = message(&w, "A04", true, false) + pv1;
        let ack = post(&w, "/api/hl7/v2/register", &sent).await;
        assert_eq!(code(&ack), "AA", "{pv1:?}: {ack:?}");
        let why = parse_message(&ack).unwrap();
        let why = why.segment("MSA").unwrap().raw(3);
        let (_, visit) = why.split_once("encounter=").expect("a visit");
        let made = w.s.db.one(Stmt::new(
            "SELECT class::text AS class FROM encounters WHERE id = $1",
            [visit.parse::<Uuid>().unwrap().into()],
        ));
        let made = made.await.unwrap().expect("the visit");
        assert_eq!(made.col::<String>("class").unwrap(), class, "{pv1:?}");
    }
}

/// A batch routes each message by its type (MSH-9) to the same handler a lone message would reach, answers
/// each with its own ACK in order, and refuses a type the PAS does not handle.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_batch_routes_every_supported_type_and_refuses_the_rest() {
    let w = world().await;
    let mut types: Vec<_> = patient_administration_system::hl7v2::routing::ROUTES
        .into_iter()
        .map(|(code, event, _)| (code, event))
        .collect();
    // Processing must continue after the unsupported message.
    types.insert(1, ("ORU", "R01"));
    let mut batch = format!(
        "BHS|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||||B-{}\r",
        w.sender,
        Uuid::new_v4().simple()
    );
    for (code, event) in &types {
        batch += &format!(
            "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||{code}^{event}|ID-{code}-{event}|P|2.5\rPID|1||{}^^^HOSP^MR||Lovelace^Ada||19900115|F\rPV1|1|I|^^{}\r",
            w.sender, w.mrn, w.bed_code
        );
    }
    batch += &format!("BTS|{}\r", types.len());
    // FND-227: the same messages, each sent alone to its own path in another world, must be answered alike.
    let alone = world().await;
    let ack = post(&w, "/api/hl7/v2/batch", &batch).await;
    let replies = patient_administration_system::hl7v2::parse_batch(&ack).unwrap();
    assert_eq!(
        replies.messages.len(),
        types.len(),
        "one ACK per message: {ack:?}"
    );
    for ((kind, event), reply) in types.iter().zip(&replies.messages) {
        let msa = reply.segment("MSA").expect("an ACK must have an MSA");
        assert_eq!(msa.raw(2), format!("ID-{kind}-{event}"), "{kind}^{event}");
        if (*kind, *event) == ("ORU", "R01") {
            assert_eq!(msa.raw(1), "AR");
            assert_eq!(msa.raw(3), "unsupported message type");
        } else {
            // Some handlers need a segment this fixture lacks. An application error is
            // expected then, but rejection as an unknown message means dispatch is broken.
            assert!(
                matches!(msa.raw(1).as_str(), "AA" | "AE"),
                "{kind}^{event}: {msa:?}"
            );
            let path =
                patient_administration_system::hl7v2::routing::path_for(kind, event).unwrap();
            let sent = format!(
                "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||{kind}^{event}|ID-{kind}-{event}|P|2.5\rPID|1||{}^^^HOSP^MR||Lovelace^Ada||19900115|F\rPV1|1|I|^^{}\r",
                alone.sender, alone.mrn, alone.bed_code
            );
            let lone = parse_message(&post(&alone, path, &sent).await).unwrap();
            let lone = lone.segment("MSA").unwrap();
            assert_eq!(
                (msa.raw(1), without_names(&w, &msa.raw(3))),
                (lone.raw(1), without_names(&alone, &lone.raw(3))),
                "{kind}^{event}"
            );
        }
    }
    // A batch that is not one is refused as a whole.
    assert_eq!(code(&post(&w, "/api/hl7/v2/batch", "not hl7").await), "AR");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn every_change_endpoint_refuses_a_patient_it_has_nothing_to_change_for() {
    let w = world().await;
    // A known person with no admission, no pre-admission and no leave.
    let created = post(&w, "/api/hl7/v2/patient", &message(&w, "A28", true, false)).await;
    assert_eq!(code(&created), "AA", "{created:?}");
    let id = person(&created).to_string();
    for (path, event) in [
        ("transfer", "A02"),
        ("discharge", "A03"),
        ("cancel-pre-admit", "A38"),
        ("change-to-outpatient", "A07"),
        ("cancel-admit", "A11"),
        ("cancel-transfer", "A12"),
        ("cancel-discharge", "A13"),
        ("leave-start", "A21"),
        ("leave-end", "A22"),
    ] {
        let url = format!("/api/hl7/v2/{path}");
        let ack = post(&w, &url, &message(&w, event, true, true)).await;
        assert_eq!(code(&ack), "AE", "{path}: {ack:?}");
        assert!(!ack.contains(&id), "{path} disclosed the person id");
        // The refusal says why, in words fit for the sender.
        assert!(ack.contains("MSA|AE|"), "{path}: {ack:?}");
    }
    // A merge names a source number in MRG-1; with none it is refused before anything is read.
    let no_mrg = post(
        &w,
        "/api/hl7/v2/merge",
        &message(&w, "A40", true, false).replace("MRG|", "XXX|"),
    )
    .await;
    assert_eq!(code(&no_mrg), "AE", "{no_mrg:?}");
}

/// FR-257: a number belongs to whoever issued it. Two hospitals' patients with the same number stay two people, and a
/// merge never takes the other hospital's.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_same_number_from_two_hospitals_is_two_people_and_merges_only_its_own() {
    let w = world().await;
    let send = async |event: &str, path: &str, pid3: &str, born: &str, mrg: Option<&str>| {
        let mut m = format!(
            "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||ADT^{event}|{}|P|2.5\rEVN|{event}|20261116120000\r\
             PID|1||{pid3}||Lovelace^Ada||{born}|F\r",
            w.sender,
            Uuid::new_v4().simple()
        );
        if let Some(old) = mrg {
            m += &format!("MRG|{old}\r");
        }
        post(&w, path, &m).await
    };
    let add =
        async |pid3: &str, born: &str| send("A28", "/api/hl7/v2/patient", pid3, born, None).await;
    let (north, south) = (
        format!("{}^^^NORTH^MR", w.mrn),
        format!("{}^^^SOUTH^MR", w.mrn),
    );

    let a = add(&north, "19900115").await;
    let b = add(&south, "19900115").await;
    assert!(
        a.contains("created person") && b.contains("created person"),
        "{a} {b}"
    );
    assert_ne!(
        person(&a),
        person(&b),
        "one number, two hospitals, two people"
    );
    let again = add(&north, "19900115").await;
    assert!(again.contains("matched existing person"), "{again}");
    assert_eq!(person(&again), person(&a));

    // The right number and hospital with another date of birth waits for a person.
    let other_day = add(&north, "19900116").await;
    assert!(
        other_day.contains("MSA|AE|") && other_day.contains("another date of birth"),
        "{other_day}"
    );

    // A word in place of a number is nobody's: the second person sent with it is not the first (H-23).
    for born in ["", "19850203"] {
        let nobody = add("UNKNOWN^^^NORTH^MR", born).await;
        assert!(
            nobody.contains("MSA|AE|") && nobody.contains("PID-3.1 (MRN) is required"),
            "{nobody}"
        );
    }

    // A merge of EAST's number takes neither of them; of SOUTH's, only SOUTH's.
    let kept = format!("KEEP-{}^^^NORTH^MR", w.mrn);
    assert!(add(&kept, "19900115").await.contains("created person"));
    let east = format!("{}^^^EAST^MR", w.mrn);
    let none = send("A40", "/api/hl7/v2/merge", &kept, "19900115", Some(&east)).await;
    assert!(none.contains("patient in MRG-1 not found"), "{none}");
    let merged = send("A40", "/api/hl7/v2/merge", &kept, "19900115", Some(&south)).await;
    assert!(
        merged.contains("MSA|AA|")
            && merged.contains(&format!("merged source={} into", person(&b))),
        "{merged}"
    );
    let still = add(&north, "19900115").await;
    assert_eq!(person(&still), person(&a), "NORTH's patient is untouched");
}

/// FR-260: an update changes what the message says and keeps the rest of the record.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn an_update_keeps_what_the_message_does_not_say() {
    let stub = StubPersonClient::new();
    let w = world().await;
    let id = Uuid::new_v4();
    let held = serde_json::json!({
        "name": { "family": "Byron", "given": ["Ada"] },
        "birth_date": "1990-01-15",
        "identifiers": [
            { "system": "https://fhir.nhs.uk/Id/nhs-number", "value": "9434765919" },
            { "value": w.mrn, "assigner": "HOSP" }
        ],
        "telecom": [{ "system": "phone", "use": "mobile", "value": "07700900001" }]
    });
    stub.insert(patient_administration_system::upstream::Person {
        id,
        data: held.as_object().unwrap().clone(),
    });
    let people: Arc<dyn patient_administration_system::upstream::PersonClient> = Arc::new(stub);
    let w = World {
        s: w.s.clone().with_person_client(people.clone()),
        ..w
    };
    for (path, event) in [("update", "A08"), ("update-person", "A31")] {
        let ack = post(
            &w,
            &format!("/api/hl7/v2/{path}"),
            &message(&w, event, true, false),
        )
        .await;
        assert!(ack.contains("MSA|AA|"), "{event}: {ack}");
        let ctx = patient_administration_system::upstream::UserContext::default();
        let now = people.get(id, &ctx).await.unwrap().data;
        assert_eq!(now["name"]["family"], "Lovelace", "{event}");
        assert_eq!(now["gender"], "female");
        assert_eq!(now["identifiers"], held["identifiers"], "{event}");
        assert_eq!(now["telecom"], held["telecom"], "{event}");
    }
}

/// Everyone person-service holds in this world.
async fn people(w: &World) -> Vec<Uuid> {
    let client = w.s.person_client.as_ref().unwrap();
    let ctx = patient_administration_system::upstream::UserContext::system();
    let found = client.search("", 1000, &ctx).await.unwrap();
    found.iter().map(|p| p.id).collect()
}

async fn delete(app: axum::Router, uri: String) -> u16 {
    app.oneshot(Request::delete(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// FR-287: whoever asks, and by whichever route, a patient in a bed stays.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_patient_in_a_bed_is_not_deleted_by_message_rest_or_fhir() {
    let w = world().await;
    let ack = post(&w, "/api/hl7/v2/admit", &in_bed(&w, "A01", &w.bed_code)).await;
    assert_eq!(code(&ack), "AA", "{ack:?}");
    let id = people(&w).await[0];

    let a23 = post(
        &w,
        "/api/hl7/v2/delete-patient",
        &message(&w, "A23", true, false),
    )
    .await;
    assert_eq!(code(&a23), "AE", "{a23:?}");
    let rest = patient_administration_system::api::rest::router(w.s.clone());
    assert_eq!(delete(rest, format!("/api/patients/{id}")).await, 409);
    let fhir = patient_administration_system::api::fhir::fhir_router(w.s.clone());
    assert_eq!(delete(fhir, format!("/fhir/Patient/{id}")).await, 409);
    assert_eq!(people(&w).await, [id], "the person is still there");

    // Once they have left, the record can go.
    let out = post(&w, "/api/hl7/v2/discharge", &in_bed(&w, "A03", &w.bed_code)).await;
    assert_eq!(code(&out), "AA", "{out:?}");
    let rest = patient_administration_system::api::rest::router(w.s.clone());
    assert_eq!(delete(rest, format!("/api/patients/{id}")).await, 200);
    assert!(people(&w).await.is_empty());
}

/// FR-288: a mistyped number must not leave a person behind who does not exist.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_message_about_a_patient_nobody_knows_makes_nobody() {
    let w = world().await;
    for (path, event) in [
        ("transfer", "A02"),
        ("discharge", "A03"),
        ("change-to-inpatient", "A06"),
        ("change-to-outpatient", "A07"),
        ("cancel-admit", "A11"),
        ("cancel-transfer", "A12"),
        ("cancel-discharge", "A13"),
        ("leave-start", "A21"),
        ("leave-end", "A22"),
        ("cancel-pre-admit", "A38"),
    ] {
        let ack = post(
            &w,
            &format!("/api/hl7/v2/{path}"),
            &in_bed(&w, event, &w.bed_code),
        )
        .await;
        assert_eq!(code(&ack), "AE", "{event}: {ack:?}");
        assert!(
            ack.contains("patient in PID-3 not found"),
            "{event}: {ack:?}"
        );
        assert!(people(&w).await.is_empty(), "{event} made a person");
    }
    for (path, event) in [
        ("schedule-reschedule", "S13"),
        ("schedule-modify", "S14"),
        ("schedule-cancel", "S15"),
        ("schedule-delete", "S17"),
        ("schedule-no-show", "S26"),
    ] {
        let m = message(&w, "A08", true, false).replace("ADT^A08", &format!("SIU^{event}"))
            + &format!("SCH||{}|||||||30|min|^^^20270601090000\r", Uuid::new_v4());
        let ack = post(&w, &format!("/api/hl7/v2/{path}"), &m).await;
        assert_eq!(code(&ack), "AE", "{event}: {ack:?}");
        assert!(people(&w).await.is_empty(), "{event} made a person");
    }
}
