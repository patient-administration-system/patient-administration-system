//! Outbound HL7 v2 segment + frame encoders for the v0.44 publisher.
//!
//! These helpers build the message types that PAS emits to a downstream
//! EMR peer over MLLP after an outbox event commits. The data flow is:
//!
//! 1. `Hl7v2MllpPublisher` reads a `DomainEvent` off the outbox.
//! 2. It hydrates the underlying domain rows (Encounter / Appointment /
//!    Bed) from the local DB plus an upstream `Person` (and optionally
//!    `Worker`) snapshot from `person-service` / `worker-service`.
//! 3. It calls one of the `encode_*` helpers below to produce the wire
//!    payload.
//! 4. It MLLP-frames the payload and writes it to the peer.
//!
//! Each builder is pure and synchronous — no I/O, no clock reads except
//! the explicit `now: Timestamp` parameter — so they're trivial to
//! unit-test. Hydration + transport are the publisher's job.

use jiff::Timestamp;
use uuid::Uuid;

use super::{Segment, encode_message, message, segment};
use crate::communication::names::{self, PersonName};
use crate::db::repositories::bed::BedLocation;
use crate::models::appointment::AppointmentStatus;
use crate::models::encounter::{Encounter, EncounterClass, EncounterStatus};
use crate::models::facility::Bed;

const ENCODING_CHARS: &str = "^~\\&";
const PROCESSING_ID: &str = "P";
const VERSION_ID: &str = "2.5";
const DEFAULT_FAC: &str = "FAC";

/// Format a timestamp as HL7 `YYYYMMDDHHMMSS±HHMM`: local time in `PAS_TIMEZONE`, with its offset so that no receiver
/// has to guess (FR-264). In UTC, `+0000`, while no zone is set.
pub fn fmt_ts(t: Timestamp) -> String {
    fmt_ts_in(
        t,
        crate::inbound::messages::timezone().unwrap_or(jiff::tz::TimeZone::UTC),
    )
}

fn fmt_ts_in(t: Timestamp, zone: jiff::tz::TimeZone) -> String {
    t.to_zoned_datetime(zone)
        .strftime("%Y%m%d%H%M%S%z")
        .to_string()
}

/// Build MSH for an outbound message. `msg_type` is the family
/// (e.g. `"ADT"`, `"SIU"`); `trigger` is the event code
/// (e.g. `"A01"`, `"S12"`). `control_id` should be unique per frame —
/// the publisher passes the outbox row id stringified.
pub fn build_msh(
    sender: &str,
    receiver: &str,
    msg_type: &str,
    trigger: &str,
    control_id: &str,
    now: Timestamp,
) -> Segment {
    segment(
        "MSH",
        vec![
            "|".into(),
            ENCODING_CHARS.into(),
            esc(sender),
            DEFAULT_FAC.into(),
            esc(receiver),
            DEFAULT_FAC.into(),
            fmt_ts(now),
            String::new(),
            format!("{}^{}", esc(msg_type), esc(trigger)),
            esc(control_id),
            PROCESSING_ID.into(),
            VERSION_ID.into(),
        ],
    )
}

/// EVN segment. `recorded` is the event-recording timestamp.
pub fn build_evn(trigger: &str, recorded: Timestamp) -> Segment {
    segment("EVN", vec![esc(trigger), fmt_ts(recorded)])
}

/// HL7 table 0203 style type codes are two to five capitals or digits (`MR`, `NH`, `PI`).
fn is_type_code(s: &str) -> bool {
    (2..=5).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// A value as it may be written into a field or a component: the delimiters, the escape character and line
/// breaks are replaced by their escape sequences, so a `|`, `^`, `&`, `~`, `\` or line break in a name, an
/// address or a reason for the appointment cannot start a new component, field or segment (NFR-47).
fn esc(value: &str) -> String {
    super::escape_value(value)
}

fn field<'a>(i: &'a serde_json::Value, k: &str) -> Option<&'a str> {
    i.get(k)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// PID-3 (PCC-5): every identifier on the person, each as `value^^^assigner^type`, repeated with `~`.
///
/// The type is the identifier's own `type`, or its `system` when that is a type code; nothing is guessed
/// from the value. The assigner is the identifier's own `assigner`, or the OID in a `urn:oid:` system
/// (`&oid&ISO`). When the identifier does not say, that part is left empty: an assigner is never invented.
pub fn pid3_identifiers(identifiers: Option<&serde_json::Value>) -> String {
    let Some(list) = identifiers.and_then(|v| v.as_array()) else {
        return String::new();
    };
    list.iter()
        .filter_map(|i| {
            let value = field(i, "value")?;
            let system = field(i, "system");
            let kind = field(i, "type")
                .or(system)
                .filter(|t| is_type_code(t))
                // RCA-DECL-1: an absent or unrecognised identifier type is written blank (PID-3.5).
                .unwrap_or("");
            let assigner = match (field(i, "assigner"), system) {
                (Some(a), _) => super::escape_value(a),
                (None, Some(sys)) => match sys.strip_prefix("urn:oid:") {
                    Some(oid) => format!("&{}&ISO", super::escape_value(oid)),
                    None => String::new(),
                },
                _ => String::new(),
            };
            Some(format!(
                "{}^^^{assigner}^{kind}",
                super::escape_value(value)
            ))
        })
        .collect::<Vec<_>>()
        .join("~")
}

/// Build a minimal PID for a hydrated upstream Person. Reads
/// `identifiers[0]` (CX), `name[0]` (XPN), `birth_date`, `gender`,
/// `address[0]` (XAD), the usable telecom entry (XTN, FR-250). Missing fields are left
/// empty — the EMR side is expected to tolerate empty optional fields.
pub fn build_pid(person: &crate::upstream::Person) -> Segment {
    let data = &person.data;
    let dob = data
        .get("birth_date")
        .and_then(|v| v.as_str())
        // A date is digits: anything else in the upstream value is dropped, not passed on.
        .map(|s| s.chars().filter(char::is_ascii_digit).collect::<String>())
        // RCA-DECL-1: an absent birth date is written blank (PID-7).
        .unwrap_or(String::new());
    let gender = data
        .get("gender")
        .and_then(|v| v.as_str())
        .map(gender_to_pid8)
        // RCA-DECL-1: an absent gender is written blank (PID-8).
        .unwrap_or(String::new());
    let today = crate::communication::contact_points::today();
    let address = address_xad(data.get("addresses").or_else(|| data.get("address")), today);
    let phone = telecom_xtn(data.get("telecom").or_else(|| data.get("phone")), today);
    let pid3 = pid3_identifiers(data.get("identifiers"));
    let pid5 = name_xpn(&names::read(data, today));
    segment(
        "PID",
        vec![
            "1".into(),
            String::new(),
            pid3,
            String::new(),
            pid5,
            String::new(),
            dob,
            gender,
            String::new(),
            String::new(),
            address,
            String::new(),
            phone,
        ],
    )
}

/// A bed as an HL7 v2 `PL`. A part that is not known is left empty.
fn encode_location(at: &BedLocation) -> String {
    let part = |p: &Option<String>| p.as_deref().map(esc).unwrap_or(String::new());
    let mut text = format!("{}^{}^{}", part(&at.ward), part(&at.room), esc(&at.bed));
    if at.facility.is_some() {
        text = format!("{text}^{}", part(&at.facility));
    }
    text
}

/// Build PV1 for an encounter + optional bed assignment.
/// PV1-2 is the patient class (I/O/E/P). PV1-3 is the assigned
/// location, `WARD^ROOM^BED^FACILITY`: a bed code alone is not unique (FR-263).
/// PV1-6 is the location before it, for a transfer.
/// PV1-19 is the visit id, set to the encounter id stringified.
/// PV1-44 is when the stay began, PV1-45 when it ended (only once it has).
pub fn build_pv1(
    enc: &Encounter,
    at: Option<&BedLocation>,
    before: Option<&BedLocation>,
) -> Segment {
    let class = class_to_pv1_2(enc.class);
    // RCA-DECL-1: no bed is written as no location (PV1-3).
    let location = |at: Option<&BedLocation>| at.map(encode_location).unwrap_or(String::new());
    let mut fields = vec![
        "1".into(),
        class.into(),
        location(at),
        String::new(),
        String::new(),
        location(before),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        enc.id.to_string(),
    ];
    // PV1-44 is the admission and PV1-45 the discharge (FND-115). `fields` starts at PV1-1, so PV1-44 goes in after 43.
    if matches!(
        enc.status,
        EncounterStatus::InProgress
            | EncounterStatus::Planned
            | EncounterStatus::OnLeave
            | EncounterStatus::Finished
    ) {
        fields.resize(43, String::new());
        fields.push(fmt_ts(enc.period_start));
    }
    if matches!(enc.status, EncounterStatus::Finished)
        && let Some(end) = enc.period_end
    {
        fields.push(fmt_ts(end));
    }
    segment("PV1", fields)
}

// HL7 v2.5 timestamps carry at most four fractional digits. SCH-9 keeps the full elapsed time.
fn appointment_time(t: Timestamp) -> String {
    if t.subsec_nanosecond() == 0_i32 {
        return fmt_ts(t);
    }
    let zone = crate::inbound::messages::timezone().unwrap_or(jiff::tz::TimeZone::UTC);
    t.to_zoned_datetime(zone)
        .strftime("%Y%m%d%H%M%S%.4f%z")
        .to_string()
}

/// SCH segment for an appointment. Populates SCH-1 (placer appt id),
/// SCH-2 (filler appt id, also the appointment uuid), SCH-7 (reason),
/// SCH-9 and SCH-10 (length), SCH-11 (start and end), SCH-25 (status).
pub fn build_sch(appt: &crate::models::appointment::Appointment) -> Segment {
    build_sch_for_referral(appt, None)
}

/// The referral an appointment was booked from, as the SIU names it (PCC-1).
#[derive(Debug, Clone)]
pub struct ReferralRef {
    /// This service's id for the referral.
    pub id: Uuid,
    /// The sender's own reference (an e-RS UBRN, say), when the referral came with one.
    pub external_ref: Option<String>,
}

/// [`build_sch`] that also names the referral: SCH-26 (placer order number) is the sender's reference when
/// there is one, and SCH-27 (filler order number) is this service's referral id, because a placer number
/// needs a filler number beside it. Both are bare `EI` ids with no assigning authority: this service does
/// not invent one (PCC-5). An appointment with no referral leaves both empty.
pub fn build_sch_for_referral(
    appt: &crate::models::appointment::Appointment,
    referral: Option<&ReferralRef>,
) -> Segment {
    let appt_id = appt.id.to_string();
    // RCA-DECL-1: no reason is written blank.
    let reason = appt.reason.as_deref().map(esc).unwrap_or(String::new());
    // A `TQ`: the start is its fourth component and the end its fifth (FND-116).
    let timing = format!(
        "^^^{}^{}",
        appointment_time(appt.start_datetime),
        appointment_time(appt.end_datetime),
    );
    // SCH-9 takes precedence over the end in SCH-11. Never truncate a partial minute (FND-138).
    let elapsed = appt.end_datetime.duration_since(appt.start_datetime);
    let minutes = elapsed.as_mins();
    let (length, unit) = if elapsed == jiff::SignedDuration::from_mins(minutes) {
        (minutes.to_string(), "min")
    } else {
        // Two Jiff timestamps differ by fewer than 10^21 ns, well inside Decimal's 96-bit mantissa.
        let seconds = rust_decimal::Decimal::from_i128_with_scale(elapsed.as_nanos(), 9);
        (seconds.normalize().to_string(), "s")
    };
    let status = appt_status_to_str(appt.status).to_string();
    segment(
        "SCH",
        vec![
            appt_id.clone(),
            appt_id,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            reason,
            String::new(),
            length,
            unit.into(),
            timing,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            status,
            referral
                .and_then(|r| r.external_ref.as_deref())
                .map(super::escape_value)
                // RCA-DECL-1: no referral, or one without an external reference, is written blank.
                .unwrap_or(String::new()),
            referral.map(|r| r.id.to_string()).unwrap_or(String::new()),
        ],
    )
}

/// AIS segment — referenced service. Carries the appointment uuid in
/// AIS-3.
pub fn build_ais(appt: &crate::models::appointment::Appointment) -> Segment {
    segment(
        "AIS",
        vec![
            "1".into(),
            "A".into(), // action = Add
            appt.id.to_string(),
            appointment_time(appt.start_datetime),
        ],
    )
}

/// AIL segment — appointment location. Populates AIL-3 with the bed
/// code if a bed is supplied (rare for appointments) else leaves blank.
pub fn build_ail(bed: Option<&Bed>) -> Segment {
    // RCA-DECL-1: no bed is written blank.
    let loc = bed.map(|b| esc(&b.code)).unwrap_or(String::new());
    segment("AIL", vec!["1".into(), "A".into(), loc])
}

/// AIP segment — appointment personnel. Carries the worker uuid in
/// AIP-3 when known.
pub fn build_aip(worker_id: Option<Uuid>) -> Segment {
    // RCA-DECL-1: no worker is written blank.
    let id = worker_id.map(|i| i.to_string()).unwrap_or(String::new());
    segment("AIP", vec!["1".into(), "A".into(), id])
}

/// Frame-level metadata shared by every `encode_*` entry point.
/// Bundles the MSH-3/-5/-9/-10 inputs + the wall-clock so the
/// `encode_*` signatures stay under clippy's argument-count budget.
#[derive(Debug, Clone, Copy)]
pub struct EncodeContext<'a> {
    pub sender: &'a str,
    pub receiver: &'a str,
    pub trigger: &'a str,
    pub control_id: &'a str,
    pub now: Timestamp,
}

/// Encode an ADT message: MSH + EVN + PID + PV1.
pub fn encode_adt(
    ctx: EncodeContext<'_>,
    person: &crate::upstream::Person,
    enc: &Encounter,
    at: Option<&BedLocation>,
    before: Option<&BedLocation>,
) -> String {
    let msh = build_msh(
        ctx.sender,
        ctx.receiver,
        "ADT",
        ctx.trigger,
        ctx.control_id,
        ctx.now,
    );
    let evn = build_evn(ctx.trigger, ctx.now);
    let pid = build_pid(person);
    let pv1 = build_pv1(enc, at, before);
    encode_message(&message(vec![msh, evn, pid, pv1]))
}

/// Encode a SIU message: MSH + SCH + PID + AIS + AIL + AIP.
pub fn encode_siu(
    ctx: EncodeContext<'_>,
    person: &crate::upstream::Person,
    appt: &crate::models::appointment::Appointment,
    bed: Option<&Bed>,
) -> String {
    encode_siu_for_referral(ctx, person, appt, bed, None)
}

/// [`encode_siu`] that names the referral the appointment was booked from (PCC-1).
pub fn encode_siu_for_referral(
    ctx: EncodeContext<'_>,
    person: &crate::upstream::Person,
    appt: &crate::models::appointment::Appointment,
    bed: Option<&Bed>,
    referral: Option<&ReferralRef>,
) -> String {
    let msh = build_msh(
        ctx.sender,
        ctx.receiver,
        "SIU",
        ctx.trigger,
        ctx.control_id,
        ctx.now,
    );
    let sch = build_sch_for_referral(appt, referral);
    let pid = build_pid(person);
    let ais = build_ais(appt);
    let ail = build_ail(bed);
    let aip = build_aip(appt.worker_id);
    encode_message(&message(vec![msh, sch, pid, ais, ail, aip]))
}

/// PID-5. The name the person is recorded under, with every given name after the first in the third component (HL7: "second
/// and further given names"). A name with no family part keeps its given names in their own component, and a name held only as text (a
/// mononym, or a full name nobody split) goes in the first component whole: XPN has no component for an unsplit
/// name, and an empty PID-5 would lose the person's name (QUAL-40 finding 10). Someone who goes by another name has it
/// as a second repetition of type `D`, customary (FR-283).
fn name_xpn(name: &PersonName) -> String {
    let parts = [&name.family, &name.given, &name.middle].map(|p| esc(p));
    let mut out = parts.join("^").trim_end_matches('^').to_string();
    if out.is_empty() {
        out = esc(&name.text);
    }
    if let Some(n) = &name.goes_by {
        out.push_str(&format!("~{}^{}^^^^^D", esc(&n.family), esc(&n.given)));
    }
    out
}

/// PID-11: the address to send, chosen and read as for a letter. The street is in XAD-1 and any further lines in XAD-2,
/// where an inbound message has them (FND-60).
fn address_xad(v: Option<&serde_json::Value>, today: jiff::civil::Date) -> String {
    let Some(a) = v.and_then(|v| crate::communication::postal::choose(v, today)) else {
        return String::new();
    };
    let (street, rest) = match a.lines.split_first() {
        Some((first, rest)) => (first.as_str(), rest.join(", ")),
        None => (a.text.as_str(), String::new()),
    };
    format!(
        "{}^{}^{}^{}^{}^{}",
        esc(street),
        esc(&rest),
        esc(&a.city),
        esc(&a.state),
        esc(&a.postal_code),
        esc(&a.country)
    )
}

/// PID-13: the number to send, chosen as FR-250 chooses one for a message. An entry the record marks `old`, or
/// outside its `period`, is never sent: the receiving system may call or text it, and it may now be a stranger's.
/// An email or web address, a fax and a pager are not a telephone number (FND-129). Among the rest the lower `rank` wins, then the order of the list.
fn telecom_xtn(v: Option<&serde_json::Value>, today: jiff::civil::Date) -> String {
    let Some(v) = v else {
        return String::new();
    };
    match v {
        serde_json::Value::Array(a) => a
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.get("system").and_then(|s| s.as_str()).is_none_or(|s| {
                    matches!(s.trim().to_ascii_lowercase().as_str(), "" | "phone" | "sms")
                })
            })
            .filter(|(_, t)| crate::communication::contact_points::usable(t, today))
            .filter_map(|(i, t)| {
                let value = t.get("value").and_then(|x| x.as_str())?;
                // RCA-DECL-1: an entry with no rank comes after every ranked one.
                let rank = t
                    .get("rank")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(u64::MAX);
                Some(((rank, i), value))
            })
            .min_by_key(|(k, _)| *k)
            .map(|(_, value)| esc(value))
            // RCA-DECL-1: no usable telecom value is written blank.
            .unwrap_or(String::new()),
        serde_json::Value::String(s) => esc(s),
        _ => String::new(),
    }
}

fn gender_to_pid8(g: &str) -> String {
    match g.to_ascii_lowercase().as_str() {
        "male" | "m" => "M".to_string(),
        "female" | "f" => "F".to_string(),
        "other" | "o" => "O".to_string(),
        "unknown" | "u" => "U".to_string(),
        _ => String::new(),
    }
}

fn class_to_pv1_2(c: EncounterClass) -> &'static str {
    match c {
        EncounterClass::Inpatient => "I",
        EncounterClass::Outpatient => "O",
        EncounterClass::Emergency => "E",
        EncounterClass::DayCase => "C",
        EncounterClass::HomeCare => "H",
        EncounterClass::Virtual => "V",
    }
}

fn appt_status_to_str(s: AppointmentStatus) -> &'static str {
    match s {
        AppointmentStatus::Proposed => "Proposed",
        AppointmentStatus::Booked => "Booked",
        AppointmentStatus::Arrived => "Arrived",
        AppointmentStatus::Fulfilled => "Fulfilled",
        AppointmentStatus::Cancelled => "Cancelled",
        AppointmentStatus::NoShow => "NoShow",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use serde_json::json;

    fn at(y: i16, mo: i8, d: i8, h: i8, mi: i8, s: i8) -> Timestamp {
        crate::time::utc(y, mo, d, h, mi, s)
    }

    fn sample_person() -> crate::upstream::Person {
        let mut map = serde_json::Map::new();
        map.insert(
            "identifiers".into(),
            json!([{ "system": "MR", "value": "MRN-99" }]),
        );
        map.insert(
            "name".into(),
            json!({ "family": "Doe", "given": ["Jane", "M"] }),
        );
        map.insert("birth_date".into(), json!("1990-01-15"));
        map.insert("gender".into(), json!("female"));
        map.insert(
            "addresses".into(),
            json!([{ "line": ["123 Elm"], "city": "Springfield", "state": "IL", "postal_code": "62701", "country": "US" }]),
        );
        map.insert(
            "telecom".into(),
            json!([{ "system": "phone", "value": "(555)555-0100" }]),
        );
        crate::upstream::Person {
            id: Uuid::nil(),
            data: map,
        }
    }

    #[test]
    fn an_outbound_time_is_local_and_carries_its_offset() {
        let zone = |name: &str| jiff::tz::TimeZone::get(name).unwrap();
        let (winter, summer) = (at(2026, 1, 2, 3, 4, 5), at(2026, 7, 1, 8, 30, 0));
        for (t, name, want) in [
            (winter, "Europe/Paris", "20260102040405+0100"),
            (summer, "Europe/Paris", "20260701103000+0200"),
            (summer, "America/New_York", "20260701043000-0400"),
            (summer, "Asia/Kolkata", "20260701140000+0530"),
        ] {
            assert_eq!(fmt_ts_in(t, zone(name)), want);
        }
        // The zone the tests run in (`.cargo/config.toml`).
        assert_eq!(
            fmt_ts(summer),
            fmt_ts_in(summer, crate::inbound::messages::timezone().unwrap())
        );
    }

    /// FND-116: SCH-11 is a `TQ`, whose fourth component is the start. What we send, we can read.
    #[test]
    fn an_outbound_appointment_time_is_where_a_receiver_looks_for_it() {
        let appt = crate::models::appointment::Appointment::new(
            Uuid::new_v4(),
            at(2026, 7, 1, 8, 30, 0),
            at(2026, 7, 1, 9, 15, 0),
        );
        let wire = encode_message(&message(vec![build_sch(&appt)]));
        let msg = crate::hl7v2::parse_message(&format!(
            "MSH|^~\\&|PAS|F|EMR|F|20260701||SIU^S12|X|P|2.5\r{wire}"
        ))
        .unwrap();
        let read = crate::hl7v2::pid_translation::parse_sch(msg.segment("SCH").unwrap());
        assert_eq!(read.start, Some(appt.start_datetime));
        assert_eq!(read.duration_minutes, Some(45));
    }

    #[test]
    fn test_build_msh_carries_type_and_control_id() {
        let s = build_msh(
            "PAS",
            "EMR",
            "ADT",
            "A01",
            "OUT-1",
            at(2026, 5, 31, 12, 0, 0),
        );
        let wire = encode_message(&message(vec![s]));
        assert!(
            wire.starts_with(
                "MSH|^~\\&|PAS|FAC|EMR|FAC|20260531130000+0100||ADT^A01|OUT-1|P|2.5\r"
            )
        );
    }

    #[test]
    fn an_identifier_says_its_type_and_its_assigner_and_never_an_invented_one() {
        let v = json!([
            { "system": "MR", "value": "MRN-1", "assigner": "General Hospital" },
            { "system": "urn:oid:1.2.3", "type": "NH", "value": "N&1" },
            { "system": "https://example.org/id", "value": "X-9" },
        ]);
        assert_eq!(
            pid3_identifiers(Some(&v)),
            "MRN-1^^^General Hospital^MR~N\\T\\1^^^&1.2.3&ISO^NH~X-9^^^^"
        );
        assert_eq!(pid3_identifiers(None), "");
        assert!(!pid3_identifiers(Some(&json!([{ "value": "A" }]))).contains("FAC"));
    }

    #[test]
    fn pid3_type_codes_have_two_to_five_ascii_capitals_or_digits() {
        for (candidate, want) in [
            ("A", ""),
            ("MR", "MR"),
            ("09", "09"),
            ("AB12C", "AB12C"),
            ("AB12CD", ""),
            ("Mr", ""),
            ("ÉA", ""),
            ("A-B", ""),
            ("A^B", ""),
        ] {
            for key in ["type", "system"] {
                let ids = json!([{"value": "X", (key): candidate}]);
                assert_eq!(
                    pid3_identifiers(Some(&ids)),
                    format!("X^^^^{want}"),
                    "{key} {candidate}"
                );
            }
        }
    }

    #[test]
    fn test_build_evn_shape() {
        let s = build_evn("A01", at(2026, 5, 31, 12, 0, 0));
        let wire = encode_message(&message(vec![s]));
        assert!(wire.starts_with("EVN|A01|20260531130000+0100"));
    }

    #[test]
    fn an_appointment_keeps_its_last_partial_minute() {
        use crate::hl7v2::SegmentRead;
        let start = at(2026, 7, 1, 8, 30, 0);
        for (micros, length, unit, minutes) in [
            (100, "0.0001", "s", 1),
            (59_000_000, "59", "s", 1),
            (60_000_000, "1", "min", 1),
            (60_000_100, "60.0001", "s", 2),
            (61_000_000, "61", "s", 2),
            (90_000_000, "90", "s", 2),
        ] {
            let end = start + jiff::SignedDuration::from_micros(micros);
            let appt = crate::models::appointment::Appointment::new(Uuid::new_v4(), start, end);
            let wire = encode_message(&message(vec![build_sch(&appt)]));
            let msg = crate::hl7v2::parse_message(&format!(
                "MSH|^~\\&|PAS|F|EMR|F|20260701||SIU^S12|X|P|2.5\r{wire}"
            ))
            .unwrap();
            let sch = msg.segment("SCH").unwrap();
            assert_eq!(sch.raw(9), length, "{wire}");
            assert_eq!(sch.raw(10), unit, "{wire}");
            assert_eq!(
                crate::hl7v2::pid_translation::parse_sch(sch).duration_minutes,
                Some(minutes),
                "{wire}"
            );
            assert_eq!(
                crate::hl7v2::pid_translation::parse_hl7_datetime(&sch.component_text(11, 5)),
                Some(end),
                "{wire}"
            );
        }
    }

    #[test]
    fn test_build_pid_renders_known_fields() {
        let p = sample_person();
        let s = build_pid(&p);
        let wire = encode_message(&message(vec![s]));
        assert!(wire.contains("|MRN-99^^^^MR|"));
        assert!(wire.contains("|Doe^Jane^M|"));
        assert!(wire.contains("|19900115|F|"));
        assert!(wire.contains("123 Elm^^Springfield^IL^62701^US"));
        assert!(wire.contains("(555)555-0100"));
    }

    #[test]
    fn test_build_pid_tolerates_empty_person() {
        let p = crate::upstream::Person {
            id: Uuid::nil(),
            data: serde_json::Map::new(),
        };
        let s = build_pid(&p);
        let wire = encode_message(&message(vec![s]));
        // Just confirm encoding doesn't panic and the segment exists.
        assert!(wire.starts_with("PID|1|"));

        // Non-string/non-array `given` and address `line` values fall back cleanly.
        let mut odd = serde_json::Map::new();
        odd.insert(
            "name".into(),
            serde_json::json!({ "family": "Odd", "given": 123 }),
        );
        odd.insert(
            "addresses".into(),
            serde_json::json!([{ "line": 456, "city": "Town" }]),
        );
        let odd_pid = build_pid(&crate::upstream::Person {
            id: Uuid::nil(),
            data: odd,
        });
        assert!(encode_message(&message(vec![odd_pid])).contains("Odd"));
    }

    #[test]
    fn test_build_pv1_includes_bed_code_and_class() {
        let enc = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
        let at = |ward: Option<&str>, facility: Option<&str>, bed: &str| BedLocation {
            ward: ward.map(str::to_string),
            room: ward.map(|_| "R&1".to_string()),
            bed: bed.into(),
            facility: facility.map(str::to_string),
        };
        let s = build_pv1(&enc, Some(&at(None, None, "B-101")), None);
        let wire = encode_message(&message(vec![s]));
        assert!(wire.starts_with("PV1|1|I|^^B-101|"));
        // Every part known, and where the patient was before.
        let (now, before) = (at(Some("W1"), Some("F"), "2"), at(Some("W1"), None, "1"));
        let wire = encode_message(&message(vec![build_pv1(&enc, Some(&now), Some(&before))]));
        assert!(
            wire.starts_with("PV1|1|I|W1^R\\T\\1^2^F|||W1^R\\T\\1^1|"),
            "{wire}"
        );
    }

    fn ctx<'a>(trigger: &'a str, control_id: &'a str, now: Timestamp) -> EncodeContext<'a> {
        EncodeContext {
            sender: "PAS",
            receiver: "EMR",
            trigger,
            control_id,
            now,
        }
    }

    #[test]
    fn test_encode_adt_a01_round_trip() {
        let person = sample_person();
        let enc = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
        let bed = BedLocation {
            ward: None,
            room: None,
            bed: "B-1".into(),
            facility: None,
        };
        let wire = encode_adt(
            ctx("A01", "OUT-42", at(2026, 5, 31, 12, 0, 0)),
            &person,
            &enc,
            Some(&bed),
            None,
        );
        assert!(wire.contains("|ADT^A01|OUT-42|P|2.5\r"));
        assert!(wire.contains("EVN|A01|20260531130000+0100"));
        assert!(wire.contains("PID|1|"));
        assert!(wire.contains("PV1|1|I|^^B-1|"));
    }

    #[test]
    fn test_encode_adt_a03_no_bed_still_emits_pv1() {
        let person = sample_person();
        let mut enc = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
        enc.status = EncounterStatus::Finished;
        enc.period_end = Some(at(2026, 5, 31, 18, 0, 0));
        let wire = encode_adt(
            ctx("A03", "OUT-7", at(2026, 5, 31, 18, 0, 5)),
            &person,
            &enc,
            None,
            None,
        );
        assert!(wire.contains("|ADT^A03|OUT-7|P|2.5\r"));
        assert!(wire.contains("\rPV1|1|I||"));
        assert_eq!(
            pv1_times(&wire),
            (fmt_ts(enc.period_start), "20260531190000+0100".into())
        );
    }

    /// PV1-44 and PV1-45 of a message.
    fn pv1_times(wire: &str) -> (String, String) {
        let pv1 = wire.split('\r').find(|l| l.starts_with("PV1|")).unwrap();
        let field = |n: usize| pv1.split('|').nth(n).unwrap_or("").to_string();
        (field(44), field(45))
    }

    /// FND-115: the admission time was one field too far, in the discharge time, so an admission read as a discharge.
    #[test]
    fn an_admission_is_sent_with_its_start_and_no_discharge_time() {
        for status in [
            EncounterStatus::Planned,
            EncounterStatus::InProgress,
            EncounterStatus::OnLeave,
        ] {
            let mut enc = Encounter::new(Uuid::new_v4(), EncounterClass::Inpatient);
            enc.status = status;
            enc.period_start = at(2026, 5, 31, 9, 0, 0);
            let wire = encode_adt(
                ctx("A01", "OUT-8", at(2026, 5, 31, 9, 0, 5)),
                &sample_person(),
                &enc,
                None,
                None,
            );
            assert_eq!(
                pv1_times(&wire),
                ("20260531100000+0100".into(), String::new()),
                "{status:?}"
            );
        }
    }

    #[test]
    fn test_encode_siu_s12_includes_sch_pid_ais() {
        let person = sample_person();
        let appt = crate::models::appointment::Appointment::new(
            Uuid::new_v4(),
            at(2026, 6, 1, 9, 0, 0),
            at(2026, 6, 1, 10, 0, 0),
        );
        let wire = encode_siu(
            ctx("S12", "OUT-3", at(2026, 5, 31, 12, 0, 0)),
            &person,
            &appt,
            None,
        );
        assert!(wire.contains("|SIU^S12|OUT-3|P|2.5\r"));
        assert!(wire.contains("\rSCH|"));
        assert!(wire.contains("\rPID|1|"));
        assert!(wire.contains("\rAIS|1|A|"));
        assert!(wire.contains("\rAIL|1|A|"));
        assert!(wire.contains("\rAIP|1|A|"));
    }

    /// PCC-1: the referral is named in SCH-26 (the sender's reference) and SCH-27 (our id); without one
    /// both are empty; a reference holding separators is escaped and cannot break the segment.
    #[test]
    fn the_siu_names_the_referral_in_sch_26_and_27() {
        let person = sample_person();
        let appt = crate::models::appointment::Appointment::new(
            Uuid::new_v4(),
            at(2026, 6, 1, 9, 0, 0),
            at(2026, 6, 1, 10, 0, 0),
        );
        let sch_fields = |wire: &str| -> Vec<String> {
            wire.split('\r')
                .find(|s| s.starts_with("SCH|"))
                .unwrap()
                .split('|')
                .map(str::to_string)
                .collect()
        };
        let none = encode_siu(
            ctx("S12", "OUT-4", at(2026, 5, 31, 12, 0, 0)),
            &person,
            &appt,
            None,
        );
        let f = sch_fields(&none);
        // Index 0 is the segment name, so SCH-n is at index n.
        assert!(!f[25].is_empty(), "SCH-25 is the status, always set");
        assert!(f.get(26).is_none_or(|v| v.is_empty()) && f.get(27).is_none_or(|v| v.is_empty()));

        let id = Uuid::new_v4();
        let with = encode_siu_for_referral(
            ctx("S12", "OUT-5", at(2026, 5, 31, 12, 0, 0)),
            &person,
            &appt,
            None,
            Some(&ReferralRef {
                id,
                external_ref: Some("UBRN|1&2^3".into()),
            }),
        );
        let f = sch_fields(&with);
        assert_eq!(
            f[26], "UBRN\\F\\1\\T\\2\\S\\3",
            "SCH-26, escaped: {}",
            f[26]
        );
        assert_eq!(f[27], id.to_string(), "SCH-27");
        assert_eq!(f.len(), 28, "no stray separators");

        let internal = encode_siu_for_referral(
            ctx("S12", "OUT-6", at(2026, 5, 31, 12, 0, 0)),
            &person,
            &appt,
            None,
            Some(&ReferralRef {
                id,
                external_ref: None,
            }),
        );
        let f = sch_fields(&internal);
        assert_eq!(f[26], "");
        assert_eq!(f[27], id.to_string());
    }

    #[test]
    fn test_gender_to_pid8_handles_variants() {
        assert_eq!(gender_to_pid8("Male"), "M");
        assert_eq!(gender_to_pid8("female"), "F");
        assert_eq!(gender_to_pid8("OTHER"), "O");
        assert_eq!(gender_to_pid8("u"), "U");
        assert_eq!(gender_to_pid8(""), "");
        assert_eq!(gender_to_pid8("garbage"), "");
    }

    #[test]
    fn test_class_to_pv1_2_maps_all_classes() {
        assert_eq!(class_to_pv1_2(EncounterClass::Inpatient), "I");
        assert_eq!(class_to_pv1_2(EncounterClass::Outpatient), "O");
        assert_eq!(class_to_pv1_2(EncounterClass::Emergency), "E");
        assert_eq!(class_to_pv1_2(EncounterClass::DayCase), "C");
        assert_eq!(class_to_pv1_2(EncounterClass::HomeCare), "H");
        assert_eq!(class_to_pv1_2(EncounterClass::Virtual), "V");
    }

    #[test]
    fn addresses_and_numbers_are_taken_from_the_first_usable_entry() {
        use serde_json::json;
        let address_xad =
            |v: Option<&serde_json::Value>| super::address_xad(v, jiff::civil::date(2026, 12, 11));
        assert_eq!(address_xad(None), "");
        assert_eq!(address_xad(Some(&json!("text"))), "");
        assert_eq!(address_xad(Some(&json!([]))), "");
        assert_eq!(
            address_xad(Some(
                &json!({ "line": ["1 High St", "Flat 2"], "city": "Leeds", "state": "WY", "postalCode": "LS1", "country": "GB" })
            )),
            "1 High St^Flat 2^Leeds^WY^LS1^GB"
        );
        assert_eq!(
            address_xad(Some(&json!([{ "line": "2 Low Rd", "zip": "90210" }]))),
            "2 Low Rd^^^^90210^"
        );
        // As the PAS itself makes it from an inbound message (FND-60): what came in goes out.
        let raw = "9 New St^Flat 3^Leeds^WY^LS1 1AA^GB";
        let msg = crate::hl7v2::parse_message(&format!(
            "MSH|^~\\&|A|B|C|D|20260701||ADT^A08|X|P|2.5\rPID|1||M1||Lovelace^Ada||19900115|F|||{raw}\r"
        ))
        .unwrap();
        let made = crate::hl7v2::pid_translation::pid_to_person_create(msg.segment("PID").unwrap());
        assert_eq!(address_xad(made.fields.get("addresses")), raw);
        // An address the patient has left is not sent.
        assert_eq!(
            address_xad(Some(&json!([{ "line1": "1 Old Rd", "use": "old" }]))),
            ""
        );
        assert_eq!(telecom_xtn(None, jiff::civil::date(2026, 12, 11)), "");
        assert_eq!(
            telecom_xtn(
                Some(&json!("0113 496 0000")),
                jiff::civil::date(2026, 12, 11)
            ),
            "0113 496 0000"
        );
        assert_eq!(
            telecom_xtn(
                Some(&json!([{ "system": "email" }, { "value": "+441134960000" }])),
                jiff::civil::date(2026, 12, 11)
            ),
            "+441134960000"
        );
        assert_eq!(
            telecom_xtn(Some(&json!([])), jiff::civil::date(2026, 12, 11)),
            ""
        );
        assert_eq!(
            telecom_xtn(Some(&json!(5)), jiff::civil::date(2026, 12, 11)),
            ""
        );
    }

    #[test]
    fn a_number_the_record_says_is_no_longer_the_patients_is_never_sent_downstream() {
        use serde_json::json;
        let today = jiff::civil::date(2026, 12, 11);
        let pick = |v: serde_json::Value| telecom_xtn(Some(&v), today);
        // Marked old, first on the list: the next one is sent.
        assert_eq!(
            pick(json!([
                { "system": "phone", "value": "111", "use": "old" },
                { "system": "phone", "value": "222" }
            ])),
            "222"
        );
        // The only number, and old: nothing is sent.
        assert_eq!(
            pick(json!([{ "system": "phone", "value": "111", "use": "old" }])),
            ""
        );
        // Ended yesterday, or not started until tomorrow: skipped.
        assert_eq!(
            pick(json!([
                { "system": "phone", "value": "111", "period": { "end": "2026-12-10" } },
                { "system": "phone", "value": "333", "period": { "start": "2026-12-12" } },
                { "system": "phone", "value": "444", "period": { "end": "2026-12-11T00:15:00+09:00" } },
                { "system": "phone", "value": "555", "period": { "end": "2026-12-11Tbad" } },
                { "system": "phone", "value": "222", "period": { "start": "2026-01-01", "end": "2026-12-11" } }
            ])),
            "222"
        );
        // An email is never sent as a telephone number, even first and alone.
        assert_eq!(
            pick(json!([{ "system": "email", "value": "a@example.org" }])),
            ""
        );
        // Nor is anything else that nobody can ring (FND-129).
        for system in ["fax", "Fax", "pager", "url", "other"] {
            let held = json!([
                { "system": system, "value": "111", "rank": 1 },
                { "system": "Phone", "value": "222", "rank": 2 }
            ]);
            assert_eq!(pick(held), "222", "{system}");
        }
        for system in ["sms", "", " phone "] {
            assert_eq!(pick(json!([{ "system": system, "value": "111" }])), "111");
        }
        assert_eq!(pick(json!([{ "value": "111" }])), "111");
        // Rank before list order.
        assert_eq!(
            pick(json!([
                { "system": "phone", "value": "111", "rank": 2 },
                { "system": "phone", "value": "222", "rank": 1 }
            ])),
            "222"
        );
    }

    #[test]
    fn every_appointment_status_has_its_hl7_word() {
        use AppointmentStatus::*;
        let words: Vec<_> = [Proposed, Booked, Arrived, Fulfilled, Cancelled, NoShow]
            .map(appt_status_to_str)
            .to_vec();
        assert_eq!(
            words,
            [
                "Proposed",
                "Booked",
                "Arrived",
                "Fulfilled",
                "Cancelled",
                "NoShow"
            ]
        );
    }

    /// NFR-47: text a person typed cannot change the shape of a message. Every delimiter and a line break in a
    /// name, an address, a phone number, a bed code or a reason comes back as the same text when the message is
    /// parsed, and the message has the segments and fields it would have had with plain text.
    #[test]
    fn hostile_text_cannot_add_a_field_a_component_or_a_segment() {
        use crate::hl7v2::{SegmentRead, parse_message, unescape_value};
        let nasty = "a|b^c&d~e\\f\rPID|1||EVIL\ng";
        let person = crate::upstream::Person {
            id: Uuid::new_v4(),
            data: serde_json::json!({
                "name": { "family": nasty, "given": [nasty, nasty] },
                "birth_date": "1990-01-02|x^y",
                "addresses": [{ "line": [nasty], "city": nasty, "state": nasty, "postal_code": nasty, "country": nasty }],
                "telecom": [{ "value": nasty }],
            })
            .as_object()
            .cloned()
            .unwrap(),
        };
        let start = crate::time::utc(2026, 11, 3, 9, 30, 0);
        let mut appt = crate::models::appointment::Appointment::new(
            person.id,
            start,
            start + jiff::SignedDuration::from_mins(20),
        );
        appt.reason = Some(nasty.to_string());
        let wire = encode_siu(
            EncodeContext {
                sender: nasty,
                receiver: "EMR",
                trigger: "S12",
                control_id: nasty,
                now: start,
            },
            &person,
            &appt,
            None,
        );
        let parsed = parse_message(&wire).expect("the message still parses");
        let ids: Vec<&str> = parsed.segments.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(ids, ["MSH", "SCH", "PID", "AIS", "AIL", "AIP"], "{wire}");
        let plain = encode_siu(
            EncodeContext {
                sender: "PAS",
                receiver: "EMR",
                trigger: "S12",
                control_id: "1",
                now: start,
            },
            &crate::upstream::Person {
                id: person.id,
                data: serde_json::json!({
                    "name": { "family": "A", "given": ["B", "C"] },
                    "birth_date": "1990-01-02",
                    "addresses": [{ "line": ["L"], "city": "C", "state": "S", "postal_code": "P", "country": "X" }],
                    "telecom": [{ "value": "T" }],
                })
                .as_object()
                .cloned()
                .unwrap(),
            },
            &{
                let mut a = appt.clone();
                a.reason = Some("R".into());
                a
            },
            None,
        );
        let shape = |m: &str| -> Vec<Vec<usize>> {
            m.split('\r')
                .filter(|s| !s.is_empty())
                .map(|s| s.split('|').map(|f| f.split('^').count()).collect())
                .collect()
        };
        assert_eq!(shape(&wire), shape(&plain), "{wire}");

        let pid = parsed.segments.iter().find(|s| s.name == "PID").unwrap();
        let name: Vec<String> = pid.raw(5).split('^').map(unescape_value).collect();
        assert_eq!(name, [nasty, nasty, nasty]);
        assert_eq!(pid.raw(7), "19900102");
        let address: Vec<String> = pid.raw(11).split('^').map(unescape_value).collect();
        assert_eq!(address, [nasty, "", nasty, nasty, nasty, nasty]);
        assert_eq!(unescape_value(&pid.raw(13)), nasty);
        let sch = parsed.segments.iter().find(|s| s.name == "SCH").unwrap();
        assert_eq!(unescape_value(&sch.raw(7)), nasty);
    }

    /// QUAL-40 finding 10: a name need not be a family name and a given name.
    #[test]
    fn a_name_with_no_family_part_or_held_only_as_text_is_still_sent() {
        use crate::hl7v2::SegmentRead;
        let pid5 = |name: serde_json::Value| {
            build_pid(&crate::upstream::Person {
                id: Uuid::new_v4(),
                data: serde_json::json!({ "name": name })
                    .as_object()
                    .cloned()
                    .unwrap(),
            })
            .raw(5)
        };
        assert_eq!(
            pid5(serde_json::json!({ "given": ["Sukarno"] })),
            "^Sukarno"
        );
        assert_eq!(
            pid5(serde_json::json!({ "given": ["Ana", "Maria"] })),
            "^Ana^Maria"
        );
        assert_eq!(pid5(serde_json::json!({ "text": "Björk" })), "Björk");
        assert_eq!(pid5(serde_json::json!([{ "text": " 毛泽东 " }])), "毛泽东");
        assert_eq!(pid5(serde_json::json!("Teller")), "Teller");
        // The parts win over the text when both are there, as before.
        assert_eq!(
            pid5(
                serde_json::json!({ "text": "Ada Lovelace", "family": "Lovelace", "given": ["Ada"] })
            ),
            "Lovelace^Ada"
        );
        assert_eq!(pid5(serde_json::json!({ "text": "  " })), "");
        assert_eq!(pid5(serde_json::json!(7)), "");
        assert_eq!(pid5(serde_json::json!([])), "");
        // Every middle name is sent, not only the first (FR-283).
        assert_eq!(
            pid5(serde_json::json!({ "family": "Doe", "given": ["Jane", "Marie", "Anne"] })),
            "Doe^Jane^Marie Anne"
        );
        assert_eq!(
            pid5(
                serde_json::json!([{ "family": "Babbage", "given": "Charles" }, { "family": "Other" }])
            ),
            "Babbage^Charles"
        );
        assert_eq!(pid5(serde_json::json!({})), "");
    }

    /// FR-283: the name they go by follows the recorded one, and what this service sends it reads back.
    #[test]
    fn the_name_a_person_goes_by_is_sent_as_their_customary_name() {
        use crate::hl7v2::SegmentRead;
        let data = serde_json::json!({
            "name": { "family": "O^Doe", "given": ["Jane", "Marie"] },
            "additional_names": [{ "use_type": "usual", "family": "O^Doe", "given": ["Marie~"] }]
        });
        let pid = build_pid(&crate::upstream::Person {
            id: Uuid::new_v4(),
            data: data.as_object().cloned().unwrap(),
        });
        assert_eq!(pid.raw(5), r"O\S\Doe^Jane^Marie~O\S\Doe^Marie\R\^^^^^D");
        let back = crate::hl7v2::pid_translation::pid_to_person_create(&pid).fields;
        assert_eq!(back["name"], data["name"]);
        assert_eq!(back["additional_names"], data["additional_names"]);
    }

    #[test]
    fn a_type_code_is_two_to_five_capitals_or_digits() {
        for (s, is) in [
            ("MR", true),
            ("NH", true),
            ("PI123", true),
            ("M", false),
            ("NATION", false),
            ("mr", false),
            ("M-R", false),
            ("", false),
        ] {
            assert_eq!(is_type_code(s), is, "{s:?}");
        }
    }

    #[test]
    fn family_only_pid_and_build_sch_without_referral_encode_cleanly() {
        use crate::hl7v2::SegmentRead;
        let family_only = crate::upstream::Person {
            id: Uuid::new_v4(),
            data: serde_json::json!({ "name": { "family": "Davies" } })
                .as_object()
                .cloned()
                .unwrap(),
        };
        let pid = build_pid(&family_only);
        assert_eq!(pid.raw(5), "Davies");

        let start = jiff::Timestamp::now();
        let end = start + jiff::SignedDuration::from_mins(20);
        let appt = crate::models::appointment::Appointment::new(family_only.id, start, end);
        let sch = build_sch(&appt);
        assert_eq!(sch.name, "SCH");
    }
}
