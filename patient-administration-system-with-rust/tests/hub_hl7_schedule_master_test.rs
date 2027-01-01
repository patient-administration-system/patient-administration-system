//! The HL7 v2 scheduling (SIU) and master-file (MFN) endpoints: a booking is taken, moved, changed and
//! cancelled by message, and a message that lacks what the change needs is answered `AE`. Needs PostgreSQL:
//! `cargo test -- --ignored`.
use crate::common;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::hl7v2::{SegmentRead, parse_message};
use patient_administration_system::upstream::{StubPersonClient, StubWorkerClient};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

struct World {
    s: AppState,
    sender: String,
    mrn: String,
    room_code: String,
    bed_code: String,
    workers: Arc<StubWorkerClient>,
}

async fn world() -> World {
    let workers = Arc::new(StubWorkerClient::new());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(Arc::new(StubPersonClient::new()))
        .with_worker_client(workers.clone());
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
        mrn: format!("MRN-{tag}"),
        room_code: format!("R{tag}"),
        bed_code,
        workers,
    }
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

/// A scheduling message; `filler` is the appointment id, `start` the SCH-11 time.
fn siu(w: &World, event: &str, filler: Option<&str>, start: Option<&str>) -> String {
    format!(
        "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||SIU^{event}|{}|P|2.5\rSCH|P1|{}|||||visit||30|min|{}\rPID|1||{}^^^HOSP^MR||Lovelace^Ada||19900115|F\r",
        w.sender,
        Uuid::new_v4().simple(),
        filler.unwrap_or(""),
        start.map_or(String::new(), |s| format!("^^^{s}")),
        w.mrn
    )
}

/// The first UUID in `text`.
fn uuid_in(text: &str) -> Option<String> {
    let b = text.as_bytes();
    (0..b.len().saturating_sub(35)).find_map(|i| {
        let s = text.get(i..i + 36)?;
        Uuid::parse_str(s).ok().map(|u| u.to_string())
    })
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_booking_is_taken_moved_changed_and_cancelled_by_message() {
    let w = world().await;
    let book = post(
        &w,
        "/api/hl7/v2/schedule-book",
        &siu(&w, "S12", None, Some("20271201093000")),
    )
    .await;
    assert_eq!(code(&book), "AA", "{book:?}");
    let id = uuid_in(&book).expect("the ACK names the appointment");

    // The same person cannot be in two places at once.
    let clash = post(
        &w,
        "/api/hl7/v2/schedule-book",
        &siu(&w, "S12", None, Some("20271201094000")),
    )
    .await;
    assert_eq!(code(&clash), "AE", "{clash:?}");

    let moved = post(
        &w,
        "/api/hl7/v2/schedule-reschedule",
        &siu(&w, "S13", Some(&id), Some("20271202093000")),
    )
    .await;
    assert_eq!(code(&moved), "AA", "{moved:?}");
    let changed = post(
        &w,
        "/api/hl7/v2/schedule-modify",
        &siu(&w, "S14", Some(&id), Some("20271202100000")),
    )
    .await;
    assert!(
        ["AA", "AE"].contains(&code(&changed).as_str()),
        "{changed:?}"
    );
    let cancelled = post(
        &w,
        "/api/hl7/v2/schedule-cancel",
        &siu(&w, "S15", Some(&id), None),
    )
    .await;
    assert_eq!(code(&cancelled), "AA", "{cancelled:?}");
    // The message does not say who cancelled, so the patient is not said to have (FR-258).
    let row =
        w.s.db
            .one(Stmt::new(
                "SELECT cancelled_by, cancellation_reason, \
                   (SELECT reason_code FROM audit_log WHERE entity_id = a.id AND action = 'cancel') AS audited \
                 FROM appointments a WHERE id = $1",
                [id.parse::<Uuid>().unwrap().into()],
            ))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        ["cancelled_by", "cancellation_reason", "audited"].map(|c| row.col::<String>(c).unwrap()),
        ["system", "other", "system_cancelled"]
    );
    let again = post(
        &w,
        "/api/hl7/v2/schedule-cancel",
        &siu(&w, "S15", Some(&id), None),
    )
    .await;
    assert!(["AA", "AE"].contains(&code(&again).as_str()), "{again:?}");
}

/// The refusal is a reason for the sender. Neither the patient nor either visit belongs in it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_schedule_refusal_omits_ids_and_times() {
    let w = world().await;
    // Without a placer id, a clash must be refused even when the original booking came by SIU.
    let send = async |path: &str, event: &str, id: Option<&str>, at: &str| {
        let msg = siu(&w, event, id, Some(at)).replace("SCH|P1|", "SCH||");
        post(&w, &format!("/api/hl7/v2/{path}"), &msg).await
    };
    let at = "20271201093000+0000";
    let later = "20271201120000+0000";
    let book = async |when: &str| {
        let ack = send("schedule-book", "S12", None, when).await;
        assert_eq!(code(&ack), "AA", "{ack:?}");
        uuid_in(&ack).unwrap()
    };
    let first = book(at).await;
    let second = book(later).await;
    let clash = send("schedule-book", "S12", None, at).await;
    let moved = send("schedule-reschedule", "S13", Some(&second), at).await;
    let cancel = send("schedule-cancel", "S15", Some(&first), at).await;
    assert_eq!(code(&cancel), "AA", "{cancel:?}");
    for (ack, reason) in [
        (clash, "overlap"),
        (moved, "overlap"),
        (
            send("schedule-reschedule", "S13", Some(&first), at).await,
            "terminal",
        ),
        (
            send("schedule-modify", "S14", Some(&first), at).await,
            "terminal",
        ),
    ] {
        assert_eq!(code(&ack), "AE", "{ack:?}");
        let why = parse_message(&ack).unwrap().segment("MSA").unwrap().raw(3);
        assert!(why.contains(reason), "{why}");
        assert!(uuid_in(&why).is_none() && !why.contains("2027"), "{why}");
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_scheduling_message_without_what_it_needs_is_refused_with_an_ae() {
    let w = world().await;
    let gone = Uuid::new_v4().to_string();
    // No SCH segment at all, each path sent its own trigger (another one is refused before it is read, DEV-4).
    for (path, trigger) in [
        ("schedule-book", "S12"),
        ("schedule-reschedule", "S13"),
        ("schedule-modify", "S14"),
        ("schedule-cancel", "S15"),
        ("schedule-delete", "S17"),
        ("schedule-no-show", "S26"),
    ] {
        let no_sch = format!(
            "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||SIU^{trigger}|{}|P|2.5\rPID|1||{}^^^HOSP^MR||Lovelace^Ada||19900115|F\r",
            w.sender,
            Uuid::new_v4().simple(),
            w.mrn
        );
        let url = format!("/api/hl7/v2/{path}");
        let ack = post(&w, &url, &no_sch).await;
        assert_eq!(code(&ack), "AE", "{path} without SCH: {ack:?}");
    }
    // No start time.
    let ack = post(&w, "/api/hl7/v2/schedule-book", &siu(&w, "S12", None, None)).await;
    assert_eq!(code(&ack), "AE", "{ack:?}");
    // No filler id, and a filler id that is nobody's.
    for (path, trigger) in [
        ("schedule-reschedule", "S13"),
        ("schedule-modify", "S14"),
        ("schedule-cancel", "S15"),
        ("schedule-delete", "S17"),
        ("schedule-no-show", "S26"),
    ] {
        let url = format!("/api/hl7/v2/{path}");
        let none = post(&w, &url, &siu(&w, trigger, None, Some("20271203093000"))).await;
        assert_eq!(code(&none), "AE", "{path} without a filler id: {none:?}");
        let unknown = post(
            &w,
            &url,
            &siu(&w, trigger, Some(&gone), Some("20271203093000")),
        )
        .await;
        assert_eq!(
            code(&unknown),
            "AE",
            "{path} with an unknown appointment: {unknown:?}"
        );
    }
    // Not HL7: an answer all the same.
    for path in ["schedule-book", "mfn-staff", "mfn-location"] {
        assert!(
            !post(&w, &format!("/api/hl7/v2/{path}"), "not hl7")
                .await
                .is_empty()
        );
    }
}

/// A staff master file message (MFN^M02); [`to_locations`] makes it the type the location path takes.
fn mfn(w: &World, file: &str, event: &str, key: &str, row: &str) -> String {
    format!(
        "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||MFN^M02|{}|P|2.5\rMFI|{file}|||UPD|AL\rMFE|{event}||20261116|{key}\r{row}\r",
        w.sender,
        Uuid::new_v4().simple(),
    )
}

/// FND-59: a bad entry leaves the entries before it unapplied, so the corrected file can be sent whole.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_staff_file_with_a_bad_entry_applies_none_of_it() {
    let w = world().await;
    let id = |n: u8| format!("S{n}-{}", w.sender);
    let entry = |event: &str, n: u8| {
        let id = id(n);
        format!("MFE|{event}||20261116|{id}\rSTF|{id}||Okafor^Ada||F|19800105|A\r")
    };
    let file = |entries: String| {
        format!(
            "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||MFN^M02|{}|P|2.5\rMFI|PRA|||UPD|AL\r{entries}",
            w.sender,
            Uuid::new_v4().simple(),
        )
    };
    for entries in [
        entry("MAD", 1) + "MFE|MAD|||missing\r",
        "MFE|MAD|||missing\r".to_owned() + &entry("MAD", 1),
        entry("MAD", 1) + &entry("MAD", 2).replace("19800105", "19810229"),
    ] {
        let ack = post(&w, "/api/hl7/v2/mfn-staff", &file(entries)).await;
        assert_eq!(code(&ack), "AE", "{ack}");
        assert!(
            !ack.contains("19810229") && !ack.contains("missing"),
            "{ack}"
        );
        assert!(w.workers.is_empty());
    }
    let bad = file(entry("MAD", 1) + &entry("MUP", 2));
    let ack = post(&w, "/api/hl7/v2/mfn-staff", &bad).await;
    assert_eq!(code(&ack), "AE", "{ack:?}");
    assert!(
        ack.contains("entry 2") && ack.contains("no entry was applied"),
        "{ack:?}"
    );
    assert!(w.workers.is_empty());
    // An entry may be about someone an earlier one adds, and name them and the file as HL7 codes them (FR-280).
    let coded = |event| entry(event, 1).replace(&id(1), &format!("{}^Okafor^L", id(1)));
    let good = file(coded("MAD") + &entry("MAD", 2) + &entry("MUP", 2) + &entry("MDL", 1))
        .replace("MFI|PRA|", "MFI|PRA^Practitioner master file^HL70175|");
    let ack = post(&w, "/api/hl7/v2/mfn-staff", &good).await;
    assert_eq!(code(&ack), "AA", "{ack:?}");
    assert_eq!(w.workers.len(), 1);
    let replacement = file(entry("MDL", 2) + &entry("MAD", 2) + &entry("MUP", 2));
    let ack = post(&w, "/api/hl7/v2/mfn-staff", &replacement).await;
    assert_eq!(code(&ack), "AA", "{ack:?}");
    assert_eq!(w.workers.len(), 1);
}

/// The worker service can return matches from more than one identifier system.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_staff_change_requires_one_worker_in_the_staff_system() {
    use patient_administration_system::upstream::Worker;
    let w = world().await;
    let insert = |system: &str, value: &str| {
        w.workers.insert(Worker {
            id: Uuid::new_v4(),
            data: serde_json::json!({"identifiers": [{"system": system, "value": value}]})
                .as_object()
                .unwrap()
                .clone(),
        });
    };
    let retire = async || {
        let msg = mfn(&w, "PRA", "MDL", "PRIVATE-ID", "STF|PRIVATE-ID");
        post(&w, "/api/hl7/v2/mfn-staff", &msg).await
    };
    insert("urn:other", "PRIVATE-ID");
    assert_eq!(code(&retire().await), "AE");
    assert_eq!(w.workers.len(), 1);
    insert("urn:hl7v2:staff:id", "PRIVATE-ID");
    assert_eq!(code(&retire().await), "AA");
    assert_eq!(w.workers.len(), 1);
    for _ in 0..2 {
        insert("urn:hl7v2:staff:id", "PRIVATE-ID");
    }
    let ack = retire().await;
    assert_eq!(code(&ack), "AE");
    assert!(
        ack.contains("more than one") && !ack.contains("PRIVATE-ID"),
        "{ack}"
    );
    assert_eq!(w.workers.len(), 3);
    for _ in 0..17 {
        insert("urn:other", "unrelated");
    }
    let ack = retire().await;
    assert!(ack.contains("incomplete"), "{ack}");
    assert_eq!(w.workers.len(), 20);
}

/// The same message as MFN^M05, the type `/api/hl7/v2/mfn-location` takes (DEV-4).
fn to_locations(msg: &str) -> String {
    msg.replacen("||MFN^M02|", "||MFN^M05|", 1)
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn master_file_staff_rows_add_change_and_retire_workers() {
    let w = world().await;
    let id = format!("S-{}", Uuid::new_v4().simple());
    let stf = |active: &str| format!("STF|{id}||Okafor^Ada^M||F|19800105|{active}");
    let send = |event: &'static str, active: &'static str| {
        let (w, msg) = (&w, mfn(&w, "PRA", event, &id, &stf(active)));
        async move { post(w, "/api/hl7/v2/mfn-staff", &msg).await }
    };
    let mad = send("MAD", "A").await;
    assert_eq!(code(&mad), "AA", "{mad:?}");
    assert_eq!(w.workers.len(), 1);
    let again = send("MAD", "A").await;
    assert_eq!(code(&again), "AE", "already exists: {again:?}");
    let mup = send("MUP", "I").await;
    assert_eq!(code(&mup), "AA", "{mup:?}");
    let mdl = send("MDL", "I").await;
    assert_eq!(code(&mdl), "AA", "{mdl:?}");
    assert!(w.workers.is_empty());
    for event in ["MUP", "MDL"] {
        let gone = send(event, "A").await;
        assert_eq!(code(&gone), "AE", "{event} of nobody: {gone:?}");
    }

    // What makes a message the wrong one.
    let other_file = post(
        &w,
        "/api/hl7/v2/mfn-staff",
        &mfn(&w, "LOC", "MAD", &id, &stf("A")),
    )
    .await;
    assert_eq!(code(&other_file), "AE", "{other_file:?}");
    let bad_event = send("XXX", "A").await;
    assert_eq!(code(&bad_event), "AE", "{bad_event:?}");
    let no_mfi = format!(
        "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||MFN^M02|{}|P|2.5\rMFE|MAD||20261116|x\r{}\r",
        w.sender,
        Uuid::new_v4().simple(),
        stf("A")
    );
    assert_eq!(
        code(&post(&w, "/api/hl7/v2/mfn-staff", &no_mfi).await),
        "AE"
    );
    let no_rows = mfn(&w, "PRA", "MAD", &id, "NTE|1");
    assert_eq!(
        code(&post(&w, "/api/hl7/v2/mfn-staff", &no_rows).await),
        "AE"
    );
    let orphan = format!(
        "MSH|^~\\&|{}|WARDS|PAS|HOSP|20261116120000||MFN^M02|{}|P|2.5\rMFI|PRA|||UPD|AL\r{}\r",
        w.sender,
        Uuid::new_v4().simple(),
        stf("A")
    );
    assert_eq!(
        code(&post(&w, "/api/hl7/v2/mfn-staff", &orphan).await),
        "AE"
    );
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn master_file_location_rows_add_change_and_retire_beds() {
    let w = world().await;
    let new_bed = format!("MB-{}", Uuid::new_v4().simple());
    let loc = |bed: &str, room: &str| format!("LOC|^{room}^{bed}|Bed name");
    let send = |event: &'static str, row: String| {
        let (w, msg) = (&w, to_locations(&mfn(&w, "LOC", event, &new_bed, &row)));
        async move { post(w, "/api/hl7/v2/mfn-location", &msg).await }
    };
    let incomplete = loc(&new_bed, &w.room_code) + "\rMFE|MAD|||orphan";
    let ack = send("MAD", incomplete).await;
    assert_eq!(code(&ack), "AE", "{ack:?}");
    // A clean resend can still add the same bed.
    let mad = send("MAD", loc(&new_bed, &w.room_code)).await;
    assert_eq!(code(&mad), "AA", "{mad:?}");
    let again = send("MAD", loc(&new_bed, &w.room_code)).await;
    assert_eq!(code(&again), "AE", "already exists: {again:?}");
    let no_room = send("MAD", loc("MB-NEW-2", "")).await;
    assert_eq!(code(&no_room), "AE", "{no_room:?}");
    let bad_room = send("MAD", loc("MB-NEW-3", "NO-SUCH-ROOM")).await;
    assert_eq!(code(&bad_room), "AE", "{bad_room:?}");
    let mup = send("MUP", loc(&new_bed, &w.room_code)).await;
    assert_eq!(code(&mup), "AA", "{mup:?}");
    let mdl = send("MDL", loc(&w.bed_code, &w.room_code)).await;
    assert_eq!(code(&mdl), "AA", "{mdl:?}");
    for event in ["MUP", "MDL"] {
        let gone = send(event, loc("NO-SUCH-BED", &w.room_code)).await;
        assert_eq!(code(&gone), "AE", "{event} of no bed: {gone:?}");
    }
    let no_bed = send("MAD", "LOC|WARD1^R1".to_string()).await;
    assert_eq!(code(&no_bed), "AE", "{no_bed:?}");
    let wrong_file = post(
        &w,
        "/api/hl7/v2/mfn-location",
        &to_locations(&mfn(&w, "PRA", "MAD", "X", &loc("X", "R"))),
    )
    .await;
    assert_eq!(code(&wrong_file), "AE", "{wrong_file:?}");
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_booking_that_ends_after_the_last_date_held_is_refused_not_a_panic() {
    let w = world().await;
    // Thirty minutes after 21:50 on the last day but one of 9999 is past the last instant a timestamp holds.
    let book = post(
        &w,
        "/api/hl7/v2/schedule-book",
        &siu(&w, "S12", None, Some("99991230215000")),
    )
    .await;
    assert_eq!(code(&book), "AE", "{book:?}");
    assert!(book.contains("last date"), "{book:?}");
}

/// FR-101 (AUD-4): two messages for one patient at one time, arriving together, book once; so do two moves onto one time.
/// These name no id of the sender's own (SCH-1), so nothing could follow a second visit; one that does is kept (FR-279).
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn messages_arriving_together_cannot_double_book_a_patient() {
    let w = world().await;
    let book = async |start: &str| {
        post(
            &w,
            "/api/hl7/v2/schedule-book",
            &siu(&w, "S12", None, Some(start)).replace("SCH|P1|", "SCH||"),
        )
        .await
    };
    let moved = async |id: &str, start: &str| {
        post(
            &w,
            "/api/hl7/v2/schedule-reschedule",
            &siu(&w, "S13", Some(id), Some(start)),
        )
        .await
    };
    for day in 1..=20 {
        let at = format!("202801{day:02}090000");
        let (a, b) = tokio::join!(book(&at), book(&at));
        let wins = [&a, &b].iter().filter(|t| code(t) == "AA").count();
        assert_eq!(wins, 1, "day {day}: {a:?} {b:?}");

        let first = book(&format!("202802{day:02}090000")).await;
        let second = book(&format!("202802{day:02}110000")).await;
        let (first, second) = (uuid_in(&first).unwrap(), uuid_in(&second).unwrap());
        let to = format!("202802{day:02}150000");
        let (a, b) = tokio::join!(moved(&first, &to), moved(&second, &to));
        let wins = [&a, &b].iter().filter(|t| code(t) == "AA").count();
        assert_eq!(wins, 1, "move, day {day}: {a:?} {b:?}");
    }
}

/// FR-279: all three SIU writes keep the sender's display order and reject an overlong replacement.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_clinician_name_follows_the_sender_across_booking_move_and_change() {
    use patient_administration_system::db::repositories::appointment::AppointmentRepository;
    let w = world().await;
    let send = async |event, path: &str, start, xcn: &str| {
        let m = siu(&w, event, None, start);
        let wire = format!("{m}AIP|1|D|OLD^Former\rAIP|2|A|{xcn}\r");
        post(&w, &format!("/api/hl7/v2/{path}"), &wire).await
    };
    let too_long = format!("D9^Silva^Ana^{}", "林".repeat(245));
    let refused = send("S12", "schedule-book", Some("20280301090000"), &too_long).await;
    assert_eq!(code(&refused), "AE", "{refused:?}");
    assert!(refused.contains("AIP-3 is too long") && !refused.contains("Silva"));

    let family_first = format!("D7^林^明^春^^Dr{}F", "^".repeat(12));
    let book = send(
        "S12",
        "schedule-book",
        Some("20280301090000"),
        &family_first,
    )
    .await;
    assert_eq!(code(&book), "AA", "{book:?}");
    let id = uuid_in(&book).unwrap().parse().unwrap();
    let visit = async || {
        AppointmentRepository::find_by_id(&w.s.db, id)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(visit().await.clinician_name.as_deref(), Some("Dr 林 明 春"));

    let moved = send(
        "S13",
        "schedule-reschedule",
        Some("20280302120000"),
        "D8^Silva^Ana^L^Jr^Dr",
    )
    .await;
    assert_eq!(code(&moved), "AA", "{moved:?}");
    assert_eq!(
        visit().await.clinician_name.as_deref(),
        Some("Dr Ana L Silva Jr")
    );

    let change = send("S14", "schedule-modify", None, "D9^^^^^Dr").await;
    assert_eq!(code(&change), "AA", "{change:?}");
    assert_eq!(visit().await.clinician_name.as_deref(), Some("D9"));

    let title = send("S14", "schedule-modify", None, "^^^^^Dr").await;
    assert_eq!(code(&title), "AA", "{title:?}");
    assert_eq!(visit().await.clinician_name.as_deref(), Some("D9"));
    let before = visit().await;
    for (event, path) in [("S13", "schedule-reschedule"), ("S14", "schedule-modify")] {
        let ack = send(event, path, Some("20280303150000"), &too_long).await;
        assert_eq!(code(&ack), "AE", "{ack:?}");
        assert!(ack.contains("AIP-3 is too long") && !ack.contains("Silva"));
        let after = visit().await;
        assert_eq!(after.clinician_name, before.clinician_name);
        assert_eq!(after.start_datetime, before.start_datetime);
        assert_eq!(after.updated_at, before.updated_at);
    }
}

/// FR-279: a visit another system booked at the same time as another is kept, with where it is and whom it is with,
/// and is work for a person until one of the two is moved or ended.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn an_overlap_from_another_system_is_kept_with_its_place_and_is_work_for_a_person() {
    use patient_administration_system::db::repositories::appointment::AppointmentRepository;
    use patient_administration_system::work_queue::WorkQueueService;
    let w = world().await;
    let send = async |event: &str, path: &str, own: &str, start: &str, more: &str| {
        let own = format!("SCH|{own}-{}|", w.mrn);
        let m = siu(&w, event, None, Some(start)).replace("SCH|P1|", &own);
        post(&w, &format!("/api/hl7/v2/{path}"), &format!("{m}{more}")).await
    };
    let visit = async |id: &str| {
        AppointmentRepository::find_by_id(&w.s.db, id.parse().unwrap())
            .await
            .unwrap()
            .unwrap()
    };
    let queue = WorkQueueService::new(w.s.db.clone());
    let work = async |id: &str| -> Option<(String, String, bool)> {
        queue.sync(jiff::Timestamp::now()).await.unwrap();
        w.s.db
            .one(Stmt::new(
                "SELECT w.status, w.queue, w.due_at <= a.start_datetime AS in_time FROM work_items w \
                 JOIN appointments a ON a.id = w.source_id WHERE w.kind = 'overlapping_visits' AND w.source_id = $1",
                [id.parse::<Uuid>().unwrap().into()],
            ))
            .await
            .unwrap()
            .map(|r| {
                (
                    r.col("status").unwrap(),
                    r.col("queue").unwrap(),
                    r.col("in_time").unwrap(),
                )
            })
    };
    let open = Some(("open".to_string(), "booking".to_string(), true));
    let closed = Some(("closed".to_string(), "booking".to_string(), true));

    let first = send("S12", "schedule-book", "A", "20280301090000", "").await;
    assert!(!first.contains("overlap"), "{first:?}");
    let first = uuid_in(&first).unwrap();
    assert_eq!(
        (visit(&first).await.place, work(&first).await),
        (None, None)
    );

    let whereabouts =
        "AIL|1|D|OLD^R9\rAIL|2|A|EYES^R2^^HOSP^^^Block A\rAIP|1|A|D7^Evans^Sian^^^Dr\r";
    let second = send("S12", "schedule-book", "B", "20280301091500", whereabouts).await;
    assert_eq!(code(&second), "AA", "{second:?}");
    assert!(second.contains("overlap=kept"), "{second:?}");
    let second = uuid_in(&second).unwrap();
    let kept = visit(&second).await;
    assert_eq!(kept.place.as_deref(), Some("R2, EYES, Block A"));
    assert_eq!(kept.clinician_name.as_deref(), Some("Dr Sian Evans"));
    assert_eq!(work(&second).await, open, "the visit booked last");
    assert_eq!(work(&first).await, None, "one item for the pair");

    // Moved away by its own system, with a new place; then back again, which nothing refuses either.
    let place = "AIL|1|U|EYES^R5^^^^^^^Eye clinic, ground floor\r";
    let moved = send("S13", "schedule-reschedule", "B", "20280301140000", place).await;
    assert_eq!(code(&moved), "AA", "{moved:?}");
    assert_eq!(work(&second).await, closed);
    let now = visit(&second).await;
    assert_eq!(now.place.as_deref(), Some("Eye clinic, ground floor"));
    assert_eq!(
        now.clinician_name.as_deref(),
        Some("Dr Sian Evans"),
        "a message that names nobody says nothing"
    );
    let back = send("S13", "schedule-reschedule", "B", "20280301090000", "").await;
    assert!(back.contains("overlap=kept"), "{back:?}");
    assert_eq!(work(&second).await, open);

    // The other of the two is cancelled: settled.
    let ended = send("S15", "schedule-cancel", "A", "20280301090000", "").await;
    assert_eq!(code(&ended), "AA", "{ended:?}");
    assert_eq!(work(&second).await, closed);

    // Changed where it is, with the time left alone; and a place nobody could keep is refused, not cut.
    let change = send("S14", "schedule-modify", "B", "", "AIP|1|U|D9\r").await;
    assert_eq!(code(&change), "AA", "{change:?}");
    assert_eq!(visit(&second).await.clinician_name.as_deref(), Some("D9"));
    let long = format!("AIL|1|U|^{}\r", "x".repeat(251));
    for (event, path) in [
        ("S12", "schedule-book"),
        ("S13", "schedule-reschedule"),
        ("S14", "schedule-modify"),
    ] {
        let no = send(
            event,
            path,
            if event == "S12" { "C" } else { "B" },
            "20280302090000",
            &long,
        )
        .await;
        assert!(no.contains("AIL-3 is too long"), "{no:?}");
    }
}

/// FR-259: a booking another system sent is moved, changed and ended by that system's own id for it.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_booking_made_elsewhere_is_followed_by_the_senders_own_id() {
    let w = world().await;
    // SCH-1 is the sender's id, SCH-2 what it knows of ours (nothing, unless a test says so).
    let send = async |event: &str, path: &str, placer: &str, filler: &str, start: &str| {
        // The database is kept between runs, so each run's "77" is a number of its own.
        let own = format!("SCH|{}|", placer.replace("77", &w.mrn));
        let m = siu(&w, event, Some(filler), Some(start)).replace("SCH|P1|", &own);
        post(&w, &format!("/api/hl7/v2/{path}"), &m).await
    };
    let book =
        async |placer: &str, start: &str| send("S12", "schedule-book", placer, "", start).await;
    let state = async |id: &str| {
        let row =
            w.s.db
                .one(Stmt::new(
                    "SELECT status, cancelled_by, start_datetime::text AS start \
                     FROM appointments WHERE id = $1",
                    [id.parse::<Uuid>().unwrap().into()],
                ))
                .await
                .unwrap()
                .unwrap();
        (
            row.col::<String>("status").unwrap(),
            row.col::<Option<String>>("cancelled_by").unwrap(),
            row.col::<String>("start").unwrap(),
        )
    };
    let north = uuid_in(&book("77^NORTH", "20271201093000").await).unwrap();
    let south = uuid_in(&book("77^SOUTH", "20271202093000").await).unwrap();
    let bare = uuid_in(&book("77", "20271203093000").await).unwrap();
    assert!(north != south && south != bare, "one id, three issuers");

    let moved = send(
        "S13",
        "schedule-reschedule",
        "77^NORTH",
        "",
        "20271204110000",
    )
    .await;
    assert_eq!(code(&moved), "AA", "{moved:?}");
    assert!(state(&north).await.2.starts_with("2027-12-04 11:00"));
    assert!(
        state(&south).await.2.starts_with("2027-12-02"),
        "not SOUTH's"
    );
    let changed = send("S14", "schedule-modify", "77^NORTH", "", "").await;
    assert_eq!(code(&changed), "AA", "{changed:?}");

    // A visit that would end after the last date there is.
    let endless = send(
        "S13",
        "schedule-reschedule",
        "77^NORTH",
        "",
        "99991230215959",
    )
    .await;
    assert_eq!(code(&endless), "AE", "{endless:?}");
    assert!(state(&north).await.2.starts_with("2027-12-04 11:00"));

    // An issuer with an OID is known by it, whatever name comes with it.
    let by_oid = uuid_in(&book("77^WEST^1.2.3^ISO", "20271205093000").await).unwrap();
    let ended = send("S15", "schedule-cancel", "77^WEST-2^1.2.3^ISO", "", "").await;
    assert_eq!(code(&ended), "AA", "{ended:?}");
    assert_eq!(state(&by_oid).await.0, "cancelled");

    // Another issuer's 77 is nobody's here; two ids that disagree are refused; a stranger's SCH-2 is not ours.
    let east = send("S15", "schedule-cancel", "77^EAST", "", "").await;
    assert!(east.contains("appointment in SCH-1 not found"), "{east:?}");
    let torn = send("S15", "schedule-cancel", "77^NORTH", &south, "").await;
    assert!(torn.contains("name different appointments"), "{torn:?}");
    let none = send("S15", "schedule-cancel", "", "", "").await;
    assert!(none.contains("SCH-1 or SCH-2 is required"), "{none:?}");
    assert_eq!(state(&north).await.0, "booked");

    // A live id is not booked twice, and is free again once its appointment is cancelled.
    let twice = book("77^NORTH", "20271210093000").await;
    assert!(twice.contains("SCH-1 already names"), "{twice:?}");
    let theirs = Uuid::new_v4().to_string();
    let ended = send("S15", "schedule-cancel", "77^NORTH", &theirs, "").await;
    assert_eq!(code(&ended), "AA", "{ended:?}");
    assert_eq!(state(&north).await.0, "cancelled");
    let anew = uuid_in(&book("77^NORTH", "20271210093000").await).unwrap();
    assert_ne!(anew, north);

    let missed = send("S26", "schedule-no-show", "77^SOUTH", "", "").await;
    assert_eq!(code(&missed), "AA", "{missed:?}");
    assert_eq!(state(&south).await.0, "no_show");
    let deleted = send("S17", "schedule-delete", "77", "", "").await;
    assert_eq!(code(&deleted), "AA", "{deleted:?}");
    let (status, by, _) = state(&bare).await;
    assert_eq!(
        (status.as_str(), by.as_deref()),
        ("cancelled", Some("system"))
    );

    // A word in place of an id is no id: it stops no other booking, and names no appointment (H-23).
    for start in ["20271212093000", "20271213093000"] {
        let booked = book("N/A^NORTH", start).await;
        assert_eq!(code(&booked), "AA", "{booked:?}");
    }
    let which = send("S15", "schedule-cancel", "N/A^NORTH", "", "").await;
    assert!(which.contains("SCH-1 or SCH-2 is required"), "{which:?}");

    // The longest id and issuer that are kept, and one character more of each.
    for (id, issuer, kept) in [
        (200, 5, true),
        (201, 5, false),
        (5, 500, true),
        (5, 501, false),
    ] {
        let named = format!("{}^{}", "9".repeat(id), "N".repeat(issuer));
        let start = format!("202712{}093000", 14 + (id + issuer) % 7);
        let long = book(&named, &start).await;
        assert_eq!(
            long.contains("SCH-1 is too long"),
            !kept,
            "{id} {issuer}: {long:?}"
        );
        assert_eq!(code(&long), if kept { "AA" } else { "AE" }, "{long:?}");
    }
}
