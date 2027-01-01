//! PID ↔ upstream `Person` translation.
//!
//! A minimal PID → [`PersonCreate`] mapping that produces the upstream's JSON shape directly; the PAS holds
//! no Patient type.
//!
//! ## PID fields honored
//!
//! - **PID-3** (Patient Identifier List, repeating): split on `~`. The
//!   first identifier becomes the upstream's MRN, with its issuer (component 4) as
//!   `assigner` and, for an OID, `system`; additional identifiers
//!   are not mapped (only the first repetition is read).
//! - **PID-5** (Patient Name): `family^given^middle^suffix^prefix`; of several (`~`) the legal one (type `L`), or else
//!   one with no type. A customary (`D`) or maiden (`M`) one is kept beside it (FR-283, FR-293).
//! - **PID-7** (Date of Birth): `YYYYMMDD` → `birth_date` (ISO 8601).
//! - **PID-8** (Sex): `M`/`F`/`O`/`U` → `male` / `female` / `other` /
//!   `unknown` (the upstream's lowercase convention).
//! - **PID-11** (Address): `line1^line2^city^state^zip^country` ; of several the home address (type `H`), or else a
//!   permanent, unmarked, mailing or legal one. A bad, old, temporary or office address is not read (FR-293).
//! - **PID-13** (Phone): `(area)number` → telecom entry with
//!   `system = "phone"`.
//!
//! Everything else (PID-2 external id, PID-6 mother maiden name, PID-9
//! patient alias, PID-10 race, PID-14 business phone, PID-16 marital
//! status, PID-22 ethnicity, PID-29 / PID-30 death info) is dropped at
//! this surface.

use serde_json::{Map, Value, json};

use crate::db::repositories::bed::BedLocation;
use crate::hl7v2::escape::unescape_value;
use crate::hl7v2::person_match::MessageId;
use crate::hl7v2::{Segment, SegmentRead};
use crate::upstream::PersonCreate;

/// Extract the PID-3.1 MRN value from a PID segment, if present.
/// Returns `None` when PID-3 is empty or has no first component.
pub fn extract_mrn_from_pid(pid: &Segment) -> Option<String> {
    let raw = pid.raw(3);
    if raw.is_empty() {
        return None;
    }
    // First repetition only (split on `~`).
    let first = raw.split('~').next().unwrap_or("");
    let mrn = first.split('^').next().unwrap_or("").trim();
    if mrn.is_empty() {
        None
    } else {
        Some(unescape_value(mrn))
    }
}

/// What a component says, as text. HL7's explicit null (`""`) says nothing that can be stored, so it is read as empty:
/// it must not become somebody's telephone number.
///
/// A surname and a street line may have parts of their own (`van Dam&van&Dam`), of which the first is the whole
/// (FR-280). An `&` with a space beside it is a sender's plain "and", which should have been escaped, so it is kept.
fn said(raw: &str) -> String {
    let text = match raw.split_once('&') {
        Some((whole, parts)) if !whole.ends_with(' ') && !parts.starts_with(' ') => whole,
        _ => raw,
    };
    match text.trim() {
        "\"\"" => String::new(),
        text => unescape_value(text),
    }
}

/// What a coded field (`code^text^system`) says to a reader: its text, or its code when it has none (FR-280).
fn words_of(s: &Segment, field: usize) -> Option<String> {
    [2, 1]
        .map(|c| said(&s.component_text(field, c)))
        .into_iter()
        .find(|t| !t.is_empty())
}

/// PID-13 as a contact point: the home number, or else a mobile or work number, marked as such. A fax, a modem, an email
/// address and a number for emergencies are not a number to ring the patient on (FR-280).
fn telephone(field: &str) -> Option<Value> {
    let numbers: Vec<(Option<&str>, String)> = field
        .split('~')
        .filter_map(|r| {
            let parts: Vec<String> = r.split('^').map(said).collect();
            let part = |n: usize| parts.get(n).map_or("", String::as_str).trim();
            let (used, equipment) = (part(1).to_uppercase(), part(2).to_uppercase());
            if matches!(used.as_str(), "NET" | "BPN" | "EMR" | "ASN" | "VHN")
                || matches!(
                    equipment.as_str(),
                    "FX" | "MD" | "BP" | "INTERNET" | "X.400"
                )
            {
                return None;
            }
            // The number as one text (component 1, or 12 in later versions), or in parts: country, area and local.
            let in_parts = || {
                let country = part(4).trim_start_matches('+');
                let plus = if country.is_empty() { "" } else { "+" };
                let number = format!("{plus}{country} {} {}", part(5), part(6));
                let words: Vec<&str> = number.split_whitespace().collect();
                (!part(6).is_empty()).then(|| words.join(" "))
            };
            let number = [part(0), part(11)]
                .into_iter()
                .find(|n| !n.is_empty())
                .map(str::to_string)
                .or_else(in_parts)
                .filter(|n| !n.contains('@'))?;
            let kind = match (equipment.as_str(), used.as_str()) {
                ("CP", _) => Some("mobile"),
                (_, "WPN") => Some("work"),
                _ => None,
            };
            Some((kind, number))
        })
        .collect();
    let (kind, number) = numbers
        .iter()
        .find(|(kind, _)| kind.is_none())
        .or_else(|| numbers.first())?;
    let mut point = json!({ "system": "phone", "value": number });
    if let (Some(kind), Some(point)) = (kind, point.as_object_mut()) {
        point.insert("use".to_string(), json!(kind));
    }
    Some(point)
}

/// The values of a field that may repeat (`~`), those that say something (FND-25).
fn repetitions(field: &str) -> impl Iterator<Item = &str> {
    field
        .split('~')
        .filter(|r| !r.trim_matches(['^', ' ']).is_empty())
}

/// A component of a repetition, counted from one.
fn part(repetition: &str, n: usize) -> String {
    let at = n.checked_sub(1);
    said(
        at.and_then(|at| repetition.split('^').nth(at))
            .unwrap_or(""),
    )
}

/// The type of a name or an address: its seventh component, in capitals, empty when it has none.
fn type_of(repetition: &str) -> String {
    part(repetition, 7).to_ascii_uppercase()
}

/// The repetition whose type comes first in `types`; of two alike, the first.
fn by_type<'a>(field: &'a str, types: &[&str], fits: impl Fn(&str) -> bool) -> Option<&'a str> {
    let rank = |r: &str| types.iter().position(|t| *t == type_of(r));
    repetitions(field)
        .filter(|r| rank(r).is_some() && fits(r))
        .min_by_key(|r| rank(r))
}

/// The types of a name a person is recorded under: legal, or not said.
const NAME_TYPES: [&str; 3] = ["L", "", "U"];
/// The types of an address a letter may go to, the best first: home, permanent, not said, mailing, legal.
const ADDRESS_TYPES: [&str; 5] = ["H", "P", "", "M", "L"];

/// Whether the last day an address is good for (component 14, or the end of the range in component 12) has gone by.
fn has_ended(address: &str) -> bool {
    let range = address.split('^').nth(11).unwrap_or("");
    let ends = [
        part(address, 14),
        said(range.split_once('&').map_or("", |(_, end)| end)),
    ];
    let today = crate::communication::contact_points::today();
    ends.iter()
        .filter_map(|e| iso_birth_date(e)?.parse::<jiff::civil::Date>().ok())
        .any(|end| end < today)
}

/// The names in PID-5.
pub(crate) struct Names {
    /// The one they are recorded under; empty when the message gives none.
    pub recorded: Map<String, Value>,
    /// The one they go by (FR-283).
    pub usual: Option<Value>,
    pub maiden: Option<Value>,
}

/// Read PID-5. Only a legal name, or one of no type, is the one they are recorded under now. With `any`, for a person not
/// yet known, another stands in for it, as they must have one.
pub(crate) fn names_of(pid: &Segment, any: bool) -> Names {
    let field = pid.raw(5);
    let recorded = by_type(&field, &NAME_TYPES, |_| true)
        .or_else(|| repetitions(&field).next().filter(|_| any))
        .unwrap_or("");
    let name = name_object(recorded);
    let maiden = repetitions(&field)
        .filter(|r| *r != recorded && type_of(r) == "M")
        .map(name_object)
        .find(|n| n.contains_key("family"))
        .map(|mut n| {
            n.insert("use_type".to_string(), json!("maiden"));
            Value::Object(n)
        });
    Names {
        usual: usual_name(&field, recorded, &name),
        recorded: name,
        maiden,
    }
}

/// PID-7 as `YYYY-MM-DD`, when it holds a whole date.
pub fn birth_date_of(pid: &Segment) -> Option<String> {
    iso_birth_date(pid.raw(7).trim())
}

fn iso_birth_date(text: &str) -> Option<String> {
    let digits = text.get(..8)?;
    let (Some(y), Some(m), Some(d)) = (digits.get(..4), digits.get(4..6), digits.get(6..)) else {
        return None;
    };
    digits
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| format!("{y}-{m}-{d}"))
}

/// One name (XPN) as the record holds it. The second component is the first given name, and the third the rest of them:
/// kept as one, because a message does not say where a space parts two names and where it is inside one.
fn name_object(xpn: &str) -> Map<String, Value> {
    let mut parts = xpn.split('^');
    let mut next = || said(parts.next().unwrap_or(""));
    let family = next();
    let given: Vec<String> = [next(), next()]
        .into_iter()
        .filter(|g| !g.is_empty())
        .collect();
    let (suffix, prefix) = (next(), next());
    let mut name = Map::new();
    if !family.is_empty() {
        name.insert("family".to_string(), json!(family));
    }
    if !given.is_empty() {
        name.insert("given".to_string(), json!(given));
    }
    for (key, value) in [("prefix", prefix), ("suffix", suffix)] {
        if !value.is_empty() {
            name.insert(key.to_string(), json!([value]));
        }
    }
    name
}

/// The name the message says the person goes by (FR-283): a repetition of PID-5 of type `D` (customary) other than the
/// one they are recorded under, or else "called by", the fifteenth component of that one (HL7 v2.7).
fn usual_name(field: &str, recorded: &str, name: &Map<String, Value>) -> Option<Value> {
    let component = |r: &str, n: usize| said(r.split('^').nth(n).unwrap_or(""));
    let customary = field
        .split('~')
        .filter(|r| *r != recorded && component(r, 6).eq_ignore_ascii_case("D"))
        .map(|r| (component(r, 1), component(r, 0)))
        .find(|(given, _)| !given.is_empty());
    let (given, family) = customary.unwrap_or_else(|| (component(recorded, 14), String::new()));
    if given.is_empty() {
        return None;
    }
    let mut usual = json!({ "use_type": "usual", "given": [given] });
    let family = if family.is_empty() {
        name.get("family").cloned()
    } else {
        Some(json!(family))
    };
    if let (Some(family), Some(o)) = (family, usual.as_object_mut()) {
        o.insert("family".to_string(), family);
    }
    Some(usual)
}

/// PID-8 and STF-5 use the same codes. U and unrecognised codes say
/// unknown. An absent field or an HL7 null supplies no value.
fn administrative_sex(component: &str) -> Option<&'static str> {
    match said(component).to_ascii_uppercase().as_str() {
        "" => None,
        "M" => Some("male"),
        "F" => Some("female"),
        "O" => Some("other"),
        _ => Some("unknown"),
    }
}

/// Convert a PID segment into the upstream's `PersonCreate` shape.
/// Missing fields are simply omitted from the resulting JSON map.
pub fn pid_to_person_create(pid: &Segment) -> PersonCreate {
    let mut fields: Map<String, Value> = Map::new();

    // PID-3: identifiers (first repetition only at this surface).
    // Its issuer is kept, because the number means nothing without it (FR-257).
    if let Some(id) = MessageId::read(&pid.raw(3)) {
        let mut id_obj = Map::new();
        id_obj.insert("use".to_string(), json!("official"));
        id_obj.insert("type".to_string(), json!("MRN"));
        id_obj.insert("value".to_string(), json!(id.value));
        if let Some(issuer) = id.issuer {
            id_obj.insert("assigner".to_string(), json!(issuer));
        }
        if let Some(oid) = id.issuer_oid {
            id_obj.insert("system".to_string(), json!(format!("urn:oid:{oid}")));
        }
        fields.insert(
            "identifiers".to_string(),
            Value::Array(vec![Value::Object(id_obj)]),
        );
    }

    // PID-5: name.
    let names = names_of(pid, true);
    let others: Vec<Value> = names.usual.into_iter().chain(names.maiden).collect();
    if !others.is_empty() {
        fields.insert("additional_names".to_string(), Value::Array(others));
    }
    if !names.recorded.is_empty() {
        fields.insert("name".to_string(), Value::Object(names.recorded));
    }

    // PID-7: birth_date (YYYYMMDD → YYYY-MM-DD).
    if let Some(born) = birth_date_of(pid) {
        fields.insert("birth_date".to_string(), Value::String(born));
    }

    // PID-8: sex.
    if let Some(gender) = administrative_sex(&pid.component_text(8, 1)) {
        fields.insert("gender".to_string(), Value::String(gender.to_string()));
    }

    // PID-11: address (single).
    let addresses = pid.raw(11);
    if let Some(addr_raw) = by_type(&addresses, &ADDRESS_TYPES, |a| !has_ended(a)) {
        let mut parts = addr_raw.split('^');
        let line1 = said(parts.next().unwrap_or(""));
        let line2 = said(parts.next().unwrap_or(""));
        let city = said(parts.next().unwrap_or(""));
        let state = said(parts.next().unwrap_or(""));
        let postal = said(parts.next().unwrap_or(""));
        let country = said(parts.next().unwrap_or(""));
        let mut addr = Map::new();
        if !line1.is_empty() {
            addr.insert("line1".to_string(), Value::String(line1));
        }
        if !line2.is_empty() {
            addr.insert("line2".to_string(), Value::String(line2));
        }
        if !city.is_empty() {
            addr.insert("city".to_string(), Value::String(city));
        }
        if !state.is_empty() {
            addr.insert("state".to_string(), Value::String(state));
        }
        if !postal.is_empty() {
            addr.insert("postal_code".to_string(), Value::String(postal));
        }
        if !country.is_empty() {
            addr.insert("country".to_string(), Value::String(country));
        }
        if !addr.is_empty() {
            fields.insert(
                "addresses".to_string(),
                Value::Array(vec![Value::Object(addr)]),
            );
        }
    }

    // PID-13: telecom (one telephone number).
    if let Some(phone) = telephone(&pid.raw(13)) {
        fields.insert("telecom".to_string(), Value::Array(vec![phone]));
    }

    PersonCreate { fields }
}

/// Extract the source MRN from an `MRG` segment (used by ADT^A40 merge).
/// MRG-1 has the same `value^check^scheme^facility^id_type` shape as
/// PID-3; we only care about the first component of the first
/// repetition.
pub fn extract_mrn_from_mrg(mrg: &Segment) -> Option<String> {
    let raw = mrg.raw(1);
    if raw.is_empty() {
        return None;
    }
    let first = raw.split('~').next().unwrap_or("");
    let mrn = first.split('^').next().unwrap_or("").trim();
    if mrn.is_empty() {
        None
    } else {
        Some(unescape_value(mrn))
    }
}

// ─── Segment parsers used by DFT / SIU / MFN handlers ───────────────────

/// Parsed FT1 (Financial Transaction) segment fields the PAS cares about.
/// FT1-4 posted_at, FT1-6 transaction_type, FT1-7.1 code, FT1-8 description,
/// FT1-11.1 amount, FT1-11.2 currency. Returns a typed value so the DFT^P03
/// handler can iterate and insert charges without re-parsing.
#[derive(Debug, Clone)]
pub struct Ft1 {
    /// FT1-1; `None` when the sender left it blank (it is optional in HL7). A value that is not a whole
    /// number is refused, not read as 0.
    pub set_id: Option<u32>,
    pub posted_at: Option<jiff::Timestamp>,
    pub transaction_type: String,
    pub code: String,
    pub description: String,
    pub amount: String,
    pub currency: String,
}

impl Ft1 {
    /// The set id for a message, or `?` when the sender left it blank.
    pub fn label(&self) -> String {
        self.set_id
            .map_or_else(|| "?".to_string(), |n| n.to_string())
    }
}

/// Parse a single charge. A required field that is missing or null is refused.
pub fn parse_ft1(ft1: &Segment) -> crate::Result<Ft1> {
    parse_ft1_at(ft1, 1)
}

/// Use the segment's position for diagnostics, never a sender-supplied set id.
pub(crate) fn parse_ft1_at(ft1: &Segment, label: u32) -> crate::Result<Ft1> {
    let set_id_text = ft1.raw(1);
    let set_id = match set_id_text.trim() {
        "" | "\"\"" => None,
        n => Some(n.parse::<u32>().map_err(|_| {
            crate::Error::validation(format!("FT1[{label}]-1 (set id) is not a whole number"))
        })?),
    };
    let posted_at = match ft1.raw(4).trim() {
        "" | "\"\"" => None,
        text => Some(parse_hl7_datetime(text).ok_or_else(|| {
            crate::Error::validation(format!("FT1[{label}]-4 invalid posting time"))
        })?),
    };
    let text = |s: &str| match s.trim() {
        "\"\"" => String::new(),
        value => unescape_value(value),
    };
    let transaction_type = text(&ft1.raw(6));
    // FT1-7 is composite; 7.1 is the code.
    let code = text(&ft1.component_text(7, 1));
    if code.is_empty() {
        return Err(crate::Error::validation(format!(
            "FT1[{label}]-7.1 (transaction code) is required"
        )));
    }
    let description = text(&ft1.raw(8));
    if description.is_empty() {
        return Err(crate::Error::validation(format!(
            "FT1[{label}]-8 (description) is required"
        )));
    }
    // `25.00^GBP`, or as HL7 has it, the money in parts of the first component and the kind of price after it:
    // `25.00&GBP^UP` (FR-280).
    let (whole, money) = (ft1.raw(11), ft1.component_text(11, 1));
    let mut amt_parts = if money.contains('&') {
        money.split('&')
    } else {
        whole.split('^')
    };
    let amount = amt_parts.next().unwrap_or("").trim().to_string();
    let currency = amt_parts.next().unwrap_or("").trim().to_string();
    if amount.is_empty() || amount == "\"\"" {
        return Err(crate::Error::validation(format!(
            "FT1[{label}]-11.1 (amount) is required"
        )));
    }
    if currency.is_empty() || currency == "\"\"" {
        return Err(crate::Error::validation(format!(
            "FT1[{label}]-11.2 (currency) is required"
        )));
    }
    Ok(Ft1 {
        set_id,
        posted_at,
        transaction_type,
        code,
        description,
        amount,
        currency,
    })
}

/// Read `YYYYMMDDHHMMSS[.S…][±HHMM]`, or the shorter `YYYYMMDDHHMM[±HHMM]` and `YYYYMMDD`. With no offset it is local
/// time, in `PAS_TIMEZONE` (FR-264). `None` for what cannot be read, and for a local time that does not exist because
/// the clocks go forward over it; one that the clocks repeat is the earlier.
pub fn parse_hl7_datetime(raw: &str) -> Option<jiff::Timestamp> {
    let raw = raw.trim();
    // NFR-42: "now" is the instant the message was received.
    if crate::entry_time::is_now(raw) {
        return Some(crate::entry_time::received());
    }
    parse_datetime_in(raw, || crate::inbound::messages::timezone().ok())
}

/// What a message says about when its event happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventTime {
    /// The time, when it can be read.
    pub at: Option<jiff::Timestamp>,
    /// Whether the message gives one at all.
    pub sent: bool,
}

impl EventTime {
    /// Said after the first id in the acknowledgement of an event recorded as `used`, when that is not the time sent. It
    /// is short, because MSA-3 is cut at 80 characters.
    pub fn note(self, used: jiff::Timestamp) -> &'static str {
        // The database keeps a time a little less exactly.
        let same = |at: jiff::Timestamp| used.duration_since(at).unsigned_abs().as_secs() == 0;
        if self.sent && !self.at.is_some_and(same) {
            " time=received"
        } else {
            ""
        }
    }
}

/// When the event of an ADT message happened (FR-281): the visit's own time, in the PV1 field given (44 for the start of a
/// stay, 45 for its end), or else EVN-6. EVN-2 is when it was typed in, which may be days later, so it is not read. A
/// date with no time does not say when.
pub fn event_time(message: &crate::hl7v2::Message, visit_field: Option<usize>) -> EventTime {
    let field = |segment: &str, n: usize| {
        message
            .segment(segment)
            .map(|s| said(&s.component_text(n, 1)))
            .filter(|t| !t.is_empty())
    };
    let Some(text) = visit_field
        .and_then(|n| field("PV1", n))
        .or_else(|| field("EVN", 6))
    else {
        return EventTime {
            at: None,
            sent: false,
        };
    };
    let whole = crate::entry_time::is_now(&text)
        || text.chars().take_while(char::is_ascii_digit).count() >= 12;
    EventTime {
        at: parse_hl7_datetime(&text).filter(|_| whole),
        sent: true,
    }
}

/// [`parse_hl7_datetime`] with the zone of a time that has no offset.
fn parse_datetime_in(
    raw: &str,
    local: impl FnOnce() -> Option<jiff::tz::TimeZone>,
) -> Option<jiff::Timestamp> {
    use jiff::civil::{Date, DateTime, Time};
    if !raw.is_ascii() {
        return None;
    }
    let (s, offset) = match raw.find(['+', '-']) {
        Some(idx) => {
            let base = raw.get(..idx)?;
            let sign: i32 = if raw.as_bytes().get(idx) == Some(&b'-') {
                -1
            } else {
                1
            };
            let tz_digits = raw.get(idx.checked_add(1)?..)?;
            if tz_digits.len() != 4 || !tz_digits.bytes().all(|digit| digit.is_ascii_digit()) {
                return None;
            }
            let hours: i32 = tz_digits.get(0..2)?.parse().ok()?;
            let mins: i32 = tz_digits.get(2..4)?.parse().ok()?;
            if hours > 23_i32 || mins > 59_i32 {
                return None;
            }
            let secs = hours
                .checked_mul(3600)?
                .checked_add(mins.checked_mul(60)?)?
                .checked_mul(sign)?;
            (base, Some(jiff::tz::Offset::from_seconds(secs).ok()?))
        }
        None => (raw, None),
    };
    // Tenths to ten-thousandths of a second may follow the seconds.
    let (s, nanos) = match s.split_once('.') {
        None => (s, 0_i32),
        Some((whole, part))
            if whole.len() == 14
                && (1..=4).contains(&part.len())
                && part.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (whole, format!("{part:0<9}").parse::<i32>().ok()?)
        }
        Some(_) => return None,
    };
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i16>().ok();
    let small = |a: usize, b: usize| i8::try_from(num(a, b)?).ok();
    let (hour, minute, second) = match s.len() {
        14 => (small(8, 10)?, small(10, 12)?, small(12, 14)?),
        12 => (small(8, 10)?, small(10, 12)?, 0),
        8 => (0, 0, 0),
        _ => return None,
    };
    let date = Date::new(num(0, 4)?, small(4, 6)?, small(6, 8)?).ok()?;
    let time = Time::new(hour, minute, second, nanos).ok()?;
    let at = DateTime::from_parts(date, time);
    if let Some(offset) = offset {
        return offset.to_timestamp(at).ok();
    }
    let found = local()?.to_ambiguous_timestamp(at);
    // A date alone is the start of that day, which some zones' clocks skip (Beirut, Cairo).
    if s.len() != 8 && matches!(found.offset(), jiff::tz::AmbiguousOffset::Gap { .. }) {
        return None;
    }
    found.compatible().ok()
}

/// Parsed SCH (Schedule Activity Information) segment fields the PAS
/// SIU handlers care about. SCH-1 placer id (the whole field; the SIU
/// handlers read its parts, FR-259);
/// SCH-2 filler id (PAS UUID); SCH-7 reason; SCH-9/10 duration; SCH-11
/// start datetime.
#[derive(Debug, Clone)]
pub struct Sch {
    pub placer_id: Option<String>,
    pub filler_id: Option<uuid::Uuid>,
    pub reason: Option<String>,
    pub duration_minutes: Option<u32>,
    pub start: Option<jiff::Timestamp>,
}

/// The service a scheduling message books: the universal service identifier of its first service resource (AIS-3), its
/// code or else its text.
pub fn scheduled_service(message: &crate::hl7v2::Message) -> Option<String> {
    let ais = message.segment("AIS")?;
    [1, 2]
        .iter()
        .map(|component| ais.component_text(3, *component).trim().to_string())
        .find(|text| !text.is_empty())
}

/// The longest place or clinician kept, in characters.
const MAX_WHERE_OR_WHOM: usize = 250;

/// Where a scheduling message says the visit is and whom it is with, as text to read (WPAS-27).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WhereAndWhom {
    /// The first location resource (AIL-3): its description, or else its room, point of care and building.
    pub place: Option<String>,
    /// The first person resource (AIP-3): the name, or else the sender's id for them.
    pub clinician_name: Option<String>,
}

impl WhereAndWhom {
    /// Put what the message says on the appointment. What it leaves out says nothing, and stays as it was.
    pub fn onto(self, a: &mut crate::models::appointment::Appointment) {
        if self.place.is_some() {
            a.place = self.place;
        }
        if self.clinician_name.is_some() {
            a.clinician_name = self.clinician_name;
        }
    }
}

/// AIL and AIP of a scheduling message. AIG is not read: what kind of thing it names is a code each site chooses.
///
/// # Errors
/// `Validation` when a text is too long to keep.
pub fn where_and_whom(message: &crate::hl7v2::Message) -> crate::Result<WhereAndWhom> {
    // The first resource that this message does not take away (segment action code `D`).
    let first = |name: &str| {
        message
            .segments
            .iter()
            .find(|s| s.name == name && s.raw(2).trim() != "D")
    };
    // The parts that say something; `""` is HL7's way to write that there is nothing.
    let parts = |s: &Segment, wanted: &[usize]| -> Vec<String> {
        wanted
            .iter()
            .map(|c| said(&s.component_text(3, *c)))
            .filter(|t| !t.trim().is_empty())
            .collect()
    };
    let kept = |field: &str, words: Vec<String>, between: &str| {
        let text = words.join(between);
        if text.chars().count() > MAX_WHERE_OR_WHOM {
            return Err(crate::Error::validation(format!("{field} is too long")));
        }
        Ok((!text.is_empty()).then_some(text))
    };
    let mut found = WhereAndWhom::default();
    if let Some(ail) = first("AIL") {
        let described = parts(ail, &[9]);
        let words = if described.is_empty() {
            parts(ail, &[2, 1, 7])
        } else {
            described
        };
        found.place = kept("AIL-3", words, ", ")?;
    }
    if let Some(aip) = first("AIP") {
        // XCN-18 gives the name order. Keep the existing given-first order
        // for G and senders without a recognised preference (FR-279).
        let name = if said(&aip.component_text(3, 18)) == "F" {
            parts(aip, &[2, 3, 4])
        } else {
            parts(aip, &[3, 4, 2])
        };
        let words = if name.is_empty() {
            // A title or suffix on its own cannot identify the clinician.
            parts(aip, &[1])
        } else {
            let mut words = parts(aip, &[6]);
            words.extend(name);
            words.extend(parts(aip, &[5]));
            words
        };
        found.clinician_name = kept("AIP-3", words, " ")?;
    }
    Ok(found)
}

pub fn parse_sch(sch: &Segment) -> Sch {
    let placer = {
        let raw_text = sch.raw(1);
        let raw = raw_text.trim();
        if raw.is_empty() {
            None
        } else {
            Some(unescape_value(raw))
        }
    };
    // SCH-2 names who gave the id after it, as SCH-1 does.
    let filler = uuid::Uuid::parse_str(sch.component_text(2, 1).trim()).ok();
    let reason = words_of(sch, 7);
    // SCH-11 is a TQ (timing/quantity) in v2.5, whose fourth component is the start: `^^^20261201093000`.
    // Until 2026-11-17 only a bare date-time in the whole field was read, so a standard SCH-11 gave no start
    // (found by the golden tests, HUB-7). A bare date-time is still read.
    let timing = sch.raw(11);
    let start = if timing.contains('^') {
        parse_hl7_datetime(sch.component_text(11, 4).trim())
    } else {
        parse_hl7_datetime(timing.trim())
    };
    // The fifth component is the end, in the same words as the start.
    let end = parse_hl7_datetime(sch.component_text(11, 5).trim());
    Sch {
        placer_id: placer,
        filler_id: filler,
        reason,
        duration_minutes: visit_minutes(sch, start.zip(end)),
        start,
    }
}

/// How long a visit takes, in whole minutes, or `None` when the message does not say (FND-127). SCH-9 is a number, which
/// HL7 lets have decimals, in the unit of SCH-10, which is a code (`min^minute^ISO+`); a part of a minute is a minute.
/// With no length there, or one in a unit that is not known, it is the time from the start to the end in SCH-11. With no
/// end either, an unknown unit is taken as minutes, which nearly every sender means.
///
/// A length too long to hold is unknown, not wrapped or cut short (RCA-INT-1, RCA-IN-6). So is 0: a visit that takes no
/// time overlaps nothing, and would free the clinician's slot (FND-126).
fn visit_minutes(sch: &Segment, times: Option<(jiff::Timestamp, jiff::Timestamp)>) -> Option<u32> {
    use rust_decimal::Decimal;
    let whole = |minutes: Decimal| u32::try_from(minutes.ceil()).ok().filter(|m| *m > 0);
    let length: Option<Decimal> = sch.raw(9).trim().parse().ok();
    let unit = [1, 2]
        .map(|c| sch.component_text(10, c).trim().to_ascii_lowercase())
        .into_iter()
        .find(|u| !u.is_empty());
    let to_the_end = times.and_then(|(start, end)| {
        // Round once, after taking the difference at full precision (FND-138).
        let nanos = u128::try_from(end.duration_since(start).as_nanos()).ok()?;
        u32::try_from(nanos.div_ceil(60_000_000_000))
            .ok()
            .filter(|m| *m > 0)
    });
    // RCA-DECL-1: an absent unit means minutes.
    let stated = length.and_then(|n| match unit.as_deref().unwrap_or("min") {
        "s" | "sec" | "secs" | "second" | "seconds" => n.checked_div(Decimal::from(60_i64)),
        "m" | "min" | "mins" | "minute" | "minutes" => Some(n),
        "h" | "hr" | "hrs" | "hour" | "hours" => n.checked_mul(Decimal::from(60_i64)),
        "d" | "day" | "days" => n.checked_mul(Decimal::from(1_440_i64)),
        _ => to_the_end.is_none().then_some(n),
    });
    stated.and_then(whole).or(to_the_end)
}

/// Parsed MFE+STF pair from MFN^M02. Used to add/update/soft-delete a
/// worker. `event_code` is `MAD` / `MUP` / `MDL`. `staff_id` is the
/// EMR's identifier — MFE-4 with fallback to STF-1. The worker's family
/// and given name come from STF-3 (XPN), gender from STF-5, birth_date
/// from STF-6, active from STF-7.
#[derive(Debug, Clone)]
pub struct StaffItem {
    pub event_code: String,
    pub staff_id: String,
    pub family: String,
    pub given: String,
    pub middle: Option<String>,
    pub gender: Option<String>,
    pub birth_date: Option<String>,
    pub active: bool,
}

fn master_event(mfe: &Segment) -> crate::Result<String> {
    let event = mfe.raw(1).trim().to_ascii_uppercase();
    match event.as_str() {
        "MAD" | "MUP" | "MDL" => Ok(event),
        _ => Err(crate::Error::validation("MFE-1 must be MAD/MUP/MDL")),
    }
}

pub fn parse_mfe_stf(mfe: &Segment, stf: &Segment) -> crate::Result<StaffItem> {
    let event_code = master_event(mfe)?;
    let staff_id = [mfe.component_text(4, 1), stf.component_text(1, 1)]
        .into_iter()
        .map(|value| said(&value))
        .find(|value| !value.is_empty())
        .ok_or_else(|| crate::Error::validation("MFE-4 or STF-1 (staff id) is required"))?;
    let names = stf.raw(3);
    let name = by_type(&names, &["L"], |_| true).or_else(|| repetitions(&names).next());
    let mut parts = name.unwrap_or("").split('^');
    let family = said(parts.next().unwrap_or(""));
    let given = said(parts.next().unwrap_or(""));
    let middle_raw = said(parts.next().unwrap_or(""));
    let middle = if middle_raw.is_empty() {
        None
    } else {
        Some(middle_raw)
    };
    let gender = administrative_sex(&stf.component_text(5, 1)).map(str::to_owned);
    // A birth date is a calendar day. Check the complete timestamp when supplied,
    // but keep the day as written, even when its offset would shift the UTC date.
    let birth_date = match stf.raw(6).trim() {
        "" | "\"\"" => None,
        raw => {
            let invalid = || crate::Error::validation("STF-6 must give a valid birth date");
            parse_datetime_in(raw, || Some(jiff::tz::TimeZone::UTC)).ok_or_else(invalid)?;
            Some(iso_birth_date(raw).ok_or_else(invalid)?)
        }
    };
    let active = matches!(
        stf.raw(7).trim().to_ascii_uppercase().as_str(),
        "I" | "INACTIVE"
    )
    .not();
    Ok(StaffItem {
        event_code,
        staff_id,
        family,
        given,
        middle,
        gender,
        birth_date,
        active,
    })
}

// Tiny extension trait so the active flag default-A can be expressed as
// `!matches!(…, "I" | "INACTIVE")`. Avoids pulling a whole `Not` impl.
trait NotExt {
    fn not(self) -> bool;
}
impl NotExt for bool {
    fn not(self) -> bool {
        !self
    }
}

/// Parsed MFE+LOC pair from MFN^M05 (location/bed master file).
/// `event_code` is MAD/MUP/MDL. `bed_code` is the operator key from
/// LOC-1.3 (the third PL component). `room_code` is LOC-1.2 (second PL
/// component) when present — MAD requires it so the new bed can be
/// attached to a room. `ward_code` is LOC-1.1, `facility_code` the namespace of LOC-1.4 and `bed_name` is LOC-2.
#[derive(Debug, Clone)]
pub struct LocationItem {
    pub event_code: String,
    pub bed_code: String,
    pub room_code: Option<String>,
    pub ward_code: Option<String>,
    pub facility_code: Option<String>,
    pub bed_name: Option<String>,
}

impl LocationItem {
    /// Where the bed is, for the lookup (FR-263).
    pub fn location(&self) -> BedLocation {
        BedLocation {
            ward: self.ward_code.clone(),
            room: self.room_code.clone(),
            bed: self.bed_code.clone(),
            facility: self.facility_code.clone(),
        }
    }
}

pub fn parse_mfe_loc(mfe: &Segment, loc: &Segment) -> crate::Result<LocationItem> {
    let event_code = master_event(mfe)?;
    let raw = loc.raw(1);
    let mut parts = raw.split('^');
    let part = |raw: &str| {
        let value = said(raw);
        (!value.is_empty()).then_some(value)
    };
    let ward_code = parts.next().and_then(part);
    let room_code = parts.next().and_then(part);
    let bed_code = parts
        .next()
        .and_then(part)
        .ok_or_else(|| crate::Error::validation("LOC-1.3 (bed code) is required"))?;
    let facility = parts.next().unwrap_or("").trim();
    let facility_code = part(facility);
    if facility_code.is_none() && !matches!(facility, "" | "\"\"") {
        return Err(crate::Error::validation("LOC-1.4 needs a facility code"));
    }
    let bed_name = {
        let raw_text = loc.raw(2);
        let raw = raw_text.trim();
        if raw.is_empty() {
            None
        } else {
            Some(unescape_value(raw))
        }
    };
    Ok(LocationItem {
        event_code,
        bed_code,
        room_code,
        ward_code,
        facility_code,
        bed_name,
    })
}

/// Read PV1-2 (Patient Class) — `E` = Emergency, anything else (or
/// missing) → Outpatient. Used by ADT^A04 register-outpatient to
/// pick the encounter class.
pub fn pv1_class_or_outpatient(pv1: &Segment) -> &'static str {
    let raw_text = pv1.component_text(2, 1);
    let raw = raw_text.trim();
    if raw.eq_ignore_ascii_case("E") {
        "Emergency"
    } else {
        "Outpatient"
    }
}

/// The bed PV1-3 (Assigned Patient Location, `WARD^ROOM^BED^FACILITY`) names, with every other part it gives, since a
/// bed code alone is not unique (FR-263). `None` when it names no bed.
pub fn extract_bed_location_from_pv1(pv1: &Segment) -> Option<BedLocation> {
    let field = pv1.raw(3);
    // The first repetition, and for the facility the namespace of its `HD`.
    let field = field.split('~').next().unwrap_or("");
    let mut parts = field.split('^').map(|part| {
        let part = part.split('&').next().unwrap_or("").trim();
        (!part.is_empty()).then(|| unescape_value(part))
    });
    let (ward, room, bed) = (
        parts.next().flatten(),
        parts.next().flatten(),
        parts.next().flatten()?,
    );
    Some(BedLocation {
        ward,
        room,
        bed,
        facility: parts.next().flatten(),
    })
}

/// The bed code alone (PV1-3.3).
pub fn extract_bed_code_from_pv1(pv1: &Segment) -> Option<String> {
    extract_bed_location_from_pv1(pv1).map(|at| at.bed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn sch_start_is_read_from_the_tq_start_component_or_a_bare_date_time() {
        for field in ["^^^20261201093000", "20261201093000"] {
            let m = crate::hl7v2::parse_message(&format!(
                "MSH|^~\\&|S|F|R|F|20261117||SIU^S12|X|P|2.5\rSCH|P1||||||why||30|min|{field}\r"
            ))
            .unwrap();
            let start = parse_sch(m.segment("SCH").unwrap()).start.expect(field);
            assert_eq!(start.to_string(), "2026-12-01T09:30:00Z", "{field}");
        }
    }

    use super::*;

    fn clinician(xcn: &str) -> crate::Result<Option<String>> {
        let m = crate::hl7v2::parse_message(&format!(
            "MSH|^~\\&|S|F|R|F|20261117||SIU^S12|X|P|2.5\rAIP|1|A|{xcn}\r"
        ))
        .unwrap();
        Ok(where_and_whom(&m)?.clinician_name)
    }

    #[test]
    fn the_sender_can_put_the_family_name_first_in_aip() {
        for (order, expected) in [
            ("F", "Dr 林 明 春 Jr"),
            ("G", "Dr 明 春 林 Jr"),
            ("", "Dr 明 春 林 Jr"),
            ("local", "Dr 明 春 林 Jr"),
        ] {
            let xcn = format!("D7^林^明^春^Jr^Dr{}{order}", "^".repeat(12));
            assert_eq!(clinician(&xcn).unwrap().as_deref(), Some(expected));
        }
        // The family name has subcomponents. A separator escaped in a name is literal.
        assert_eq!(
            clinician(r"D7^van Dam&van&Dam^Ana\S\María^L~D8^Other^Name")
                .unwrap()
                .as_deref(),
            Some("Ana^María L van Dam")
        );
    }

    #[test]
    fn a_title_or_suffix_alone_is_not_a_clinician_name() {
        for (xcn, expected) in [
            ("D7^^^^^Dr", Some("D7")),
            ("^^^^Jr^Dr", None),
            ("D7^李", Some("李")),
            ("D7^^Ayla", Some("Ayla")),
            ("D7^^^Ravi", Some("Ravi")),
            (r#"D7^""^""^""^Jr^Dr"#, Some("D7")),
        ] {
            assert_eq!(clinician(xcn).unwrap().as_deref(), expected, "{xcn}");
        }
    }

    #[test]
    fn the_whole_clinician_name_is_limited_in_characters() {
        let name = "林".repeat(248);
        assert_eq!(
            clinician(&format!("D7^{name}^^明")).unwrap(),
            Some(format!("明 {name}"))
        );
        assert!(clinician(&format!("D7^{name}^^明春")).is_err());
    }

    /// FND-25: `Jones^Ann~Smith^Ann` was one name, with "Ann~Smith" as the first name.
    #[test]
    fn of_repeated_names_and_addresses_one_is_read() {
        let person = |name: &str, address: &str| {
            let m = crate::hl7v2::parse_message(&format!(
                "MSH|^~\\&|S|F|R|F|20261117||ADT^A28|X|P|2.5\rPID|1||9||{name}||||||{address}\r"
            ))
            .unwrap();
            pid_to_person_create(m.segment("PID").unwrap()).fields
        };
        for (name, family) in [
            ("Jones^Ann~Smith^Ann", "Jones"),
            ("Jones^Ann^^^^^M~Smith^Ann^^^^^L", "Smith"),
            ("~Smith^Ann", "Smith"),
            ("^^~Smith^Ann^^^^^M", "Smith"),
            ("Roe^Ann^^^^^M~Doe^Ann", "Doe"),
        ] {
            let fields = person(name, "");
            assert_eq!(fields["name"]["family"], family, "{name}");
            assert_eq!(fields["name"]["given"], json!(["Ann"]), "{name}");
        }
        for (address, line) in [
            ("1 Mill Lane^^Town~2 High St^^City", "1 Mill Lane"),
            ("1 Mill Lane^^Town^^^^B~2 High St^^City^^^^H", "2 High St"),
            ("1 Mill Lane^^Town^^^^BA~2 High St^^City", "2 High St"),
        ] {
            let fields = person("Jones^Ann", address);
            assert_eq!(fields["addresses"][0]["line1"], line, "{address}");
        }
        assert!(!person("Jones^Ann", "1 Mill Lane^^Town^^^^BA").contains_key("addresses"));
        assert!(!person("~", "~").contains_key("name"));
    }

    fn ft1_with_set_id(set_id: &str) -> Segment {
        seg(
            "FT1",
            &[
                set_id,
                "",
                "",
                "",
                "",
                "CG",
                "CODE1",
                "a charge",
                "",
                "",
                "10.00^GBP",
            ],
        )
    }

    #[test]
    fn ft1_set_id_is_absent_when_blank_a_number_when_numeric_and_refused_otherwise() {
        assert_eq!(parse_ft1(&ft1_with_set_id("")).unwrap().set_id, None);
        assert_eq!(parse_ft1(&ft1_with_set_id(" 7 ")).unwrap().set_id, Some(7));
        assert_eq!(parse_ft1(&ft1_with_set_id("7")).unwrap().label(), "7");
        assert_eq!(parse_ft1(&ft1_with_set_id("")).unwrap().label(), "?");
        for bad in ["private-marker", "-1", "1.5", "4294967296"] {
            let e = parse_ft1_at(&ft1_with_set_id(bad), 3)
                .unwrap_err()
                .to_string();
            assert!(
                e.contains("FT1[3]-1")
                    && e.contains("whole number")
                    && !e.contains("private-marker"),
                "{bad}: {e}"
            );
        }
    }

    #[test]
    fn a_visit_duration_too_long_to_hold_is_unknown_not_wrapped() {
        let duration = |value: &str, unit: &str| {
            let m = crate::hl7v2::parse_message(&format!(
                "MSH|^~\\&|S|F|R|F|20261117||SIU^S12|X|P|2.5\rSCH|P1||||||why||{value}|{unit}\r"
            ))
            .unwrap();
            parse_sch(m.segment("SCH").unwrap()).duration_minutes
        };
        assert_eq!(duration("90", "min"), Some(90));
        assert_eq!(duration("90", "h"), Some(5400));
        assert_eq!(duration("2", "days"), Some(2880));
        // 4_294_967_295 hours does not fit in minutes; it is not wrapped into a small number.
        assert_eq!(duration("4294967295", "h"), None);
        assert_eq!(duration("4294967295", "min"), Some(u32::MAX));
        assert_eq!(duration("lots", "min"), None);
        // No visit takes no time: 0 is a length the sender does not know.
        assert_eq!(duration("0", "min"), None);
        assert_eq!(duration("0", "h"), None);
        assert_eq!(duration("-30", "min"), None);
        assert_eq!(duration("1", "min"), Some(1));
    }

    /// FND-128, FR-280: a field that HL7 makes of parts was read as one text, so a number to ring was kept as
    /// `^PRN^PH^^44^1632^960001`.
    #[test]
    fn a_telephone_number_is_read_from_its_parts() {
        let read = |field: &str| {
            let pid = seg(
                "PID",
                &["1", "", "M1", "", "", "", "", "", "", "", "", "", field],
            );
            pid_to_person_create(&pid).fields.remove("telecom")
        };
        let home = |n: &str| Some(json!([{ "system": "phone", "value": n }]));
        let marked =
            |n: &str, kind: &str| Some(json!([{ "system": "phone", "value": n, "use": kind }]));
        for (field, want) in [
            ("(555)555-0100", home("(555)555-0100")),
            ("01632 960001^PRN^PH", home("01632 960001")),
            ("^PRN^PH^^44^1632^960001", home("+44 1632 960001")),
            ("^PRN^PH^^+44^1632^960001^12", home("+44 1632 960001")),
            ("^PRN^PH^^^01632^960001", home("01632 960001")),
            ("^PRN^PH^^44^^1632960001", home("+44 1632960001")),
            ("^PRN^PH^^^^^^^^^+441632960001", home("+441632960001")),
            // The home number before a mobile or work one, wherever it comes.
            (
                "07700900001^PRN^CP~01632 960001^PRN^PH",
                home("01632 960001"),
            ),
            ("07700900001^PRN^CP", marked("07700900001", "mobile")),
            ("01632 960002^WPN^PH", marked("01632 960002", "work")),
            (
                "07700900001^PRN^CP~01632 960002^WPN^PH",
                marked("07700900001", "mobile"),
            ),
            // Nothing to ring the patient on.
            ("01632 960003^PRN^FX~01632 960001", home("01632 960001")),
            ("01632 960003^PRN^FX", None),
            ("01632 960003^EMR^PH", None),
            ("^NET^Internet^ada@example.org", None),
            ("ada@example.org", None),
            ("^PRN^PH^^44^1632", None),
            ("^PRN^PH", None),
            ("\"\"", None),
            ("\"\"^PRN^PH", None),
        ] {
            assert_eq!(read(field), want, "{field}");
        }
    }

    #[test]
    fn a_coded_field_is_read_for_what_it_says() {
        let pid = |name: &str, sex: &str, address: &str| {
            let row = ["1", "", "M1", "", name, "", "", sex, "", "", address];
            pid_to_person_create(&seg("PID", &row)).fields
        };
        let p = pid(
            "van Dam&van&Dam^Ada",
            "F^Female^HL70001",
            "1 High St&High St&1^^Town",
        );
        assert_eq!(p["name"]["family"], "van Dam");
        assert_eq!(p["gender"], "female");
        assert_eq!(p["addresses"][0]["line1"], "1 High St");
        // A plain "and" that the sender did not escape, and one that it did.
        let p = pid("Dam^Ada", "F", "Flats 1 & 2^A\\T\\B House^Town");
        assert_eq!(p["addresses"][0]["line1"], "Flats 1 & 2");
        assert_eq!(p["addresses"][0]["line2"], "A&B House");
        for line in ["Flats 1& 2", "Flats 1 &2"] {
            assert_eq!(pid("Dam^Ada", "F", line)["addresses"][0]["line1"], line);
        }

        let ours = uuid::Uuid::from_u128(7);
        let sch = |reason: &str| {
            let id = format!("{ours}^PAS");
            parse_sch(&seg("SCH", &["P1^EPR", &id, "", "", "", "", reason]))
        };
        assert_eq!(sch("").filler_id, Some(ours));
        for (reason, want) in [
            ("FU^Follow-up^LOCAL", Some("Follow-up")),
            ("FU", Some("FU")),
            ("FU^^LOCAL", Some("FU")),
            ("Knee \\T\\ hip", Some("Knee & hip")),
            ("\"\"", None),
            ("", None),
        ] {
            assert_eq!(sch(reason).reason.as_deref(), want, "{reason}");
        }

        let pv1 = seg("PV1", &["1", "E^Emergency^HL70004"]);
        assert_eq!(pv1_class_or_outpatient(&pv1), "Emergency");

        let stf = seg("STF", &["S1^Dam^L", "", "Dam^Ada", "", "F^Female^HL70001"]);
        for key in ["S1^Dam^L", ""] {
            let item = parse_mfe_stf(&seg("MFE", &["MAD", "", "", key]), &stf).unwrap();
            assert_eq!(item.staff_id, "S1");
            assert_eq!(item.gender.as_deref(), Some("female"));
        }
    }

    #[test]
    fn a_charge_distinguishes_a_null_field_from_a_bad_time() {
        let null = "\"\"";
        let mut fields = [null, "", "", null, "", null, "X", "Exam", "", "", "12^JPY"];
        let f = parse_ft1(&seg("FT1", &fields)).unwrap();
        assert!(f.posted_at.is_none() && f.set_id.is_none() && f.transaction_type.is_empty());
        for (i, value) in [(6, null), (7, null), (10, "\"\"^JPY"), (10, "12^\"\"")] {
            let mut missing = fields;
            missing[i] = value;
            assert!(parse_ft1(&seg("FT1", &missing)).is_err());
        }
        fields[0] = "123456789";
        fields[3] = "bad-time";
        let reason = parse_ft1_at(&seg("FT1", &fields), 2)
            .unwrap_err()
            .to_string();
        assert!(reason.contains("FT1[2]-4"));
        assert!(!reason.contains("123456789") && !reason.contains("bad-time"));
    }

    #[test]
    fn a_charge_is_read_from_its_parts() {
        let read = |amount: &str| {
            let row = [
                "1",
                "",
                "",
                "",
                "",
                "CG",
                "X\\T\\1^Scan",
                "Scan \\T\\ report",
                "",
                "",
                amount,
            ];
            let f = parse_ft1(&seg("FT1", &row)).unwrap();
            assert_eq!(
                (f.code.as_str(), f.description.as_str()),
                ("X&1", "Scan & report")
            );
            (f.amount, f.currency)
        };
        let want = ("25.00".to_string(), "EUR".to_string());
        assert_eq!(read("25.00^EUR"), want);
        assert_eq!(read("25.00&EUR^UP"), want);
        let bare = seg(
            "FT1",
            &["1", "", "", "", "", "CG", "X", "Scan", "", "", "25.00&^UP"],
        );
        assert!(parse_ft1(&bare).is_err(), "no currency is not guessed");
    }

    /// FND-130, FR-281.
    #[test]
    fn the_time_of_an_event_is_the_visits_or_the_events_and_never_when_it_was_typed_in() {
        let at = |s: &str| Some(s.parse::<jiff::Timestamp>().unwrap());
        let read = |evn: &str, start: &str, end: &str, field| {
            let gap = "|".repeat(41);
            let m = crate::hl7v2::parse_message(&format!(
                "MSH|^~\\&|S|F|R|F|20261117||ADT^A03|X|P|2.5\rEVN|A03|20261201120000+0000||||{evn}\rPV1|1|I|{gap}{start}|{end}\r"
            ))
            .unwrap();
            event_time(&m, field)
        };
        let (nine, ten, eleven) = (
            "202612010900+0000",
            "20261201100000+0000",
            "202612011100+0000",
        );
        for (evn, start, end, field, want) in [
            (eleven, nine, ten, Some(44), at("2026-12-01T09:00:00Z")),
            (eleven, nine, ten, Some(45), at("2026-12-01T10:00:00Z")),
            (eleven, nine, "", Some(45), at("2026-12-01T11:00:00Z")),
            (eleven, nine, "\"\"", Some(45), at("2026-12-01T11:00:00Z")),
            (eleven, nine, ten, None, at("2026-12-01T11:00:00Z")),
            // A date does not say when, and nor does what cannot be read. EVN-6 is not taken in its place.
            (eleven, "20261201", ten, Some(44), None),
            (eleven, "yesterday", ten, Some(44), None),
        ] {
            let got = read(evn, start, end, field);
            assert_eq!(
                got,
                EventTime {
                    at: want,
                    sent: true
                },
                "{evn} {start} {end}"
            );
        }
        let nothing = read("", "", "", Some(44));
        assert_eq!(
            nothing,
            EventTime {
                at: None,
                sent: false
            }
        );

        let now = jiff::Timestamp::now();
        let day = jiff::SignedDuration::from_hours(24);
        assert_eq!(nothing.note(now), "");
        let said = EventTime {
            at: Some(now),
            sent: true,
        };
        assert_eq!(said.note(now), "");
        assert!(said.note(now - day).contains("time=received"));
        assert!(
            EventTime {
                at: None,
                sent: true
            }
            .note(now)
            .contains("time=received")
        );
        assert!(read("NOW", "", "", None).at.is_some());
    }

    /// FND-127: the unit is a code, so an hour sent as HL7 writes it was read as one minute, and seconds as minutes.
    #[test]
    fn a_visit_lasts_as_long_as_its_sender_says() {
        let minutes = |value: &str, unit: &str, timing: &str| {
            let m = crate::hl7v2::parse_message(&format!(
                "MSH|^~\\&|S|F|R|F|20261117||SIU^S12|X|P|2.5\rSCH|P1||||||why||{value}|{unit}|{timing}\r"
            ))
            .unwrap();
            parse_sch(m.segment("SCH").unwrap()).duration_minutes
        };
        let start = "^^^20261201093000";
        let to_ten_fifteen = "^^^20261201093000^20261201101500";
        for (value, unit, timing, want) in [
            ("1", "h^hour^ISO+", start, Some(60)),
            ("1.5", "HR", start, Some(90)),
            ("2", "d^day^ISO+", start, Some(2880)),
            ("45", "min^minute^ISO+", start, Some(45)),
            ("45", "^minutes", start, Some(45)),
            ("45", "M", start, Some(45)),
            ("45", "", start, Some(45)),
            ("45.0", "min", start, Some(45)),
            ("1800", "s^second^ISO+", start, Some(30)),
            ("1801", "sec", start, Some(31)),
            // What SCH-9 says comes first, and then the end.
            ("30", "min", to_ten_fifteen, Some(30)),
            ("", "", to_ten_fifteen, Some(45)),
            ("", "", "^^^20261201093000^20261201093000.0001", Some(1)),
            ("", "", "^^^20261201093000^20261201093059.9999", Some(1)),
            ("", "", "^^^20261201093000^20261201093100", Some(1)),
            ("", "", "^^^20261201093000^20261201093100.0001", Some(2)),
            (
                "",
                "",
                "^^^20261201093000.0001^20261201093100.0001",
                Some(1),
            ),
            ("0", "min", to_ten_fifteen, Some(45)),
            ("1", "session", to_ten_fifteen, Some(45)),
            // A unit nobody knows, and no end: minutes, as it always was.
            ("45", "minuten", start, Some(45)),
            ("", "", start, None),
            // An end that is not after the start says nothing.
            ("", "", "^^^20261201093000^20261201093000", None),
            ("", "", "^^^20261201093000^20261201090000", None),
        ] {
            assert_eq!(
                minutes(value, unit, timing),
                want,
                "{value} {unit} {timing}"
            );
        }
    }

    fn seg(name: &str, fields: &[&str]) -> Segment {
        crate::hl7v2::segment(name, fields.iter().map(|f| (*f).to_string()).collect())
    }

    #[test]
    fn test_extract_mrn_first_rep_first_component() {
        let pid = seg("PID", &["1", "", "MRN-001^^^FAC^MR", ""]);
        assert_eq!(extract_mrn_from_pid(&pid).as_deref(), Some("MRN-001"));
    }

    #[test]
    fn test_extract_mrn_empty_field_returns_none() {
        let pid = seg("PID", &["1", "", "", ""]);
        assert!(extract_mrn_from_pid(&pid).is_none());
    }

    #[test]
    fn test_extract_mrn_uses_first_repetition() {
        let pid = seg(
            "PID",
            &["1", "", "FIRST-MRN^^^FAC^MR~SECOND-MRN^^^FAC2^MR", ""],
        );
        assert_eq!(extract_mrn_from_pid(&pid).as_deref(), Some("FIRST-MRN"));
    }

    /// FR-283.
    #[test]
    fn the_name_a_person_goes_by_is_read_from_its_repetition_or_component() {
        let read = |name: &str| pid_to_person_create(&seg("PID", &["1", "", "M", "", name])).fields;
        let usual = |given: &str, family: &str| json!([{ "use_type": "usual", "given": [given], "family": family }]);
        for (name, other) in [
            ("Doe^Jane^Marie~Doe^Marie^^^^^D", usual("Marie", "Doe")),
            (
                "Smith^Marie^^^^^d~Doe^Jane^Marie^^^^L",
                usual("Marie", "Smith"),
            ),
            ("Doe^Jane^Marie~^Marie^^^^^D", usual("Marie", "Doe")),
            ("Doe^Jane^Marie^^^^L^^^^^^^^Marie", usual("Marie", "Doe")),
        ] {
            let p = read(name);
            assert_eq!(
                p["name"],
                json!({ "family": "Doe", "given": ["Jane", "Marie"] }),
                "{name}"
            );
            assert_eq!(p["additional_names"], other, "{name}");
        }
        // A former, maiden or pet name is not what to call them, and the only name is the one they are recorded under.
        for name in [
            "Doe^Jane^Marie~Doe^Marie^^^^^N~Roe^Jane^^^^^M",
            "Doe^Jane^Marie~Doe^^^^^^D",
            "Doe^Marie^^^^^D",
        ] {
            let others = read(name).remove("additional_names").unwrap_or(json!([]));
            let called = others
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["use_type"] == "usual");
            assert!(!called, "{name}");
        }
    }

    #[test]
    fn test_pid_to_person_full_fields() {
        let pid = seg(
            "PID",
            &[
                "1",
                "",
                "MRN-001^^^FAC^MR",
                "",
                "Doe^Jane^Marie",
                "",
                "19900115",
                "F",
                "",
                "",
                "123 Elm^Apt 4^Springfield^IL^62701^US",
                "",
                "(555)555-0100",
            ],
        );
        let pc = pid_to_person_create(&pid);
        assert_eq!(
            pc.fields["name"]["family"].as_str(),
            Some("Doe"),
            "got {:?}",
            pc.fields
        );
        assert_eq!(pc.fields["name"]["given"][0].as_str(), Some("Jane"));
        assert_eq!(pc.fields["name"]["given"][1].as_str(), Some("Marie"));
        assert_eq!(pc.fields["birth_date"].as_str(), Some("1990-01-15"));
        assert_eq!(pc.fields["gender"].as_str(), Some("female"));
        assert_eq!(
            pc.fields["addresses"][0]["postal_code"].as_str(),
            Some("62701")
        );
        assert_eq!(
            pc.fields["telecom"][0]["value"].as_str(),
            Some("(555)555-0100")
        );
        assert_eq!(
            pc.fields["identifiers"][0]["value"].as_str(),
            Some("MRN-001")
        );
    }

    #[test]
    fn test_pid_to_person_missing_fields_omits_them() {
        let pid = seg("PID", &["1", "", "MRN-002^^^FAC^MR", "", "Doe^John"]);
        let pc = pid_to_person_create(&pid);
        assert!(pc.fields.contains_key("name"));
        assert!(pc.fields.contains_key("identifiers"));
        assert!(!pc.fields.contains_key("birth_date"));
        assert!(!pc.fields.contains_key("gender"));
        assert!(!pc.fields.contains_key("addresses"));
        assert!(!pc.fields.contains_key("telecom"));
    }

    #[test]
    fn patient_and_staff_distinguish_an_unknown_sex_from_an_omitted_one() {
        for (raw, want) in [
            ("m^Male", Some("male")),
            ("F", Some("female")),
            ("O", Some("other")),
            ("U^Unknown", Some("unknown")),
            ("X", Some("unknown")),
            ("", None),
            ("\"\"", None),
        ] {
            let pid = seg("PID", &["1", "", "MRN", "", "Doe^Jane", "", "", raw]);
            let person = pid_to_person_create(&pid);
            assert_eq!(
                person.fields.get("gender").and_then(Value::as_str),
                want,
                "PID-8: {raw}"
            );
            let stf = seg("STF", &["S1", "", "Doe^Jane", "", raw]);
            let staff = parse_mfe_stf(&mfe("MAD", "S1"), &stf).unwrap();
            assert_eq!(staff.gender.as_deref(), want, "STF-5: {raw}");
        }
    }

    #[test]
    fn an_offset_is_one_sign_and_four_digits_with_hours_and_minutes_in_range() {
        let read = |raw: &str| parse_datetime_in(raw, || None).map(|t| t.to_string());
        for (raw, utc) in [
            ("202701010000+2359", "2026-12-31T00:01:00Z"),
            ("202701010000-2359", "2027-01-01T23:59:00Z"),
            ("20270101000000.125+0545", "2026-12-31T18:15:00.125Z"),
            ("202701010000-0030", "2027-01-01T00:30:00Z"),
        ] {
            assert_eq!(read(raw).as_deref(), Some(utc), "{raw}");
        }
        for suffix in [
            "+2400", "-2400", "+0060", "-0160", "+123", "+12345", "+01:00", "++100", "+-100",
            "-00+1", "+00-1", "--100", "-+100", "+0x00",
        ] {
            assert_eq!(read(&format!("202701010000{suffix}")), None, "{suffix}");
        }
    }

    #[test]
    fn no_time_is_read_from_an_empty_field_or_other_digits() {
        for raw in ["", " ", "+0100", "２０２７０１０１", "2027010１"] {
            assert_eq!(parse_hl7_datetime(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn the_service_is_the_code_of_ais_3_or_else_its_text() {
        for (ais, want) in [
            ("AIS|1|A|PHYSIO^Physiotherapy^L", Some("PHYSIO")),
            ("AIS|1|A| ^ Physiotherapy ^L", Some("Physiotherapy")),
            ("AIS|1|A|^^L", None),
            ("AIL|1|A|PHYSIO", None),
        ] {
            let m = crate::hl7v2::parse_message(&format!(
                "MSH|^~\\&|S|F|R|F|20261117||SIU^S12|X|P|2.5\r{ais}\r"
            ))
            .unwrap();
            assert_eq!(scheduled_service(&m).as_deref(), want, "{ais}");
        }
    }

    #[test]
    fn test_extract_bed_code_from_pv1() {
        let pv1 = seg("PV1", &["1", "I", "WARD1^ROOM1^BED1"]);
        assert_eq!(extract_bed_code_from_pv1(&pv1).as_deref(), Some("BED1"));
    }

    /// FR-264, on both days the clocks change in France in 2027 (28 March and 31 October).
    #[test]
    fn a_time_with_no_offset_is_local_and_the_clock_changes_are_decided() {
        let paris = || jiff::tz::TimeZone::get("Europe/Paris").ok();
        let read = |raw: &str| parse_datetime_in(raw, paris).map(|t| t.to_string());
        for (raw, utc) in [
            ("202707010930", "2027-07-01T07:30:00Z"),
            ("20270701093000", "2027-07-01T07:30:00Z"),
            ("202712010930", "2027-12-01T08:30:00Z"),
            ("20270701", "2027-06-30T22:00:00Z"),
            // Its own offset wins.
            ("202707010930+0000", "2027-07-01T09:30:00Z"),
            ("202707010930-0500", "2027-07-01T14:30:00Z"),
            // Fractions of a second.
            ("20270701093000.5", "2027-07-01T07:30:00.5Z"),
            ("20270701093000.1234+0100", "2027-07-01T08:30:00.1234Z"),
            // Either side of the hour that does not exist, and the hour that comes twice: the first.
            ("202703280159", "2027-03-28T00:59:00Z"),
            ("202703280300", "2027-03-28T01:00:00Z"),
            ("202710310230", "2027-10-31T00:30:00Z"),
            ("202710310300", "2027-10-31T02:00:00Z"),
        ] {
            assert_eq!(read(raw).as_deref(), Some(utc), "{raw}");
        }
        for raw in [
            "202703280200",
            "20270328023000",
            "20270701093000.",
            "20270701093000.12345",
            "202707010930.5",
            "20270701093000.5x",
        ] {
            assert_eq!(read(raw), None, "{raw}");
        }
        // With no zone, a time with no offset is not guessed.
        assert!(parse_datetime_in("202707010930", || None).is_none());
        assert!(parse_datetime_in("202707010930+0100", || None).is_some());
    }

    #[test]
    fn every_part_of_pv1_3_is_read_and_a_missing_part_is_none() {
        let read = |field: &str| extract_bed_location_from_pv1(&seg("PV1", &["1", "I", field]));
        let at = read("W1^R1^1^HOSP&2.16.1&ISO~W2^R2^2").unwrap();
        assert_eq!(
            (
                at.ward.as_deref(),
                at.room.as_deref(),
                at.bed.as_str(),
                at.facility.as_deref()
            ),
            (Some("W1"), Some("R1"), "1", Some("HOSP"))
        );
        let at = read("^^1").unwrap();
        assert_eq!((at.ward, at.room, at.facility), (None, None, None));
        assert!(read("W1^R1^").is_none());
    }

    #[test]
    fn test_extract_bed_code_missing_third_component() {
        let pv1 = seg("PV1", &["1", "I", "WARD1^ROOM1"]);
        assert!(extract_bed_code_from_pv1(&pv1).is_none());
    }

    #[test]
    fn test_extract_bed_code_empty_field() {
        let pv1 = seg("PV1", &["1", "I", ""]);
        assert!(extract_bed_code_from_pv1(&pv1).is_none());
    }

    #[test]
    fn test_extract_mrn_from_mrg() {
        let mrg = seg("MRG", &["MRN-OLD^^^FAC^MR"]);
        assert_eq!(extract_mrn_from_mrg(&mrg).as_deref(), Some("MRN-OLD"));
    }

    #[test]
    fn test_extract_mrn_from_mrg_empty() {
        let mrg = seg("MRG", &[""]);
        assert!(extract_mrn_from_mrg(&mrg).is_none());
    }

    #[test]
    fn test_pv1_class_emergency() {
        let pv1 = seg("PV1", &["1", "E"]);
        assert_eq!(pv1_class_or_outpatient(&pv1), "Emergency");
    }

    #[test]
    fn test_pv1_class_default_outpatient() {
        let pv1 = seg("PV1", &["1", "O"]);
        assert_eq!(pv1_class_or_outpatient(&pv1), "Outpatient");
    }

    #[test]
    fn test_pv1_class_missing_defaults_outpatient() {
        let pv1 = seg("PV1", &["1"]);
        assert_eq!(pv1_class_or_outpatient(&pv1), "Outpatient");
    }

    #[test]
    fn test_multibyte_dates_are_not_dates_and_do_not_panic() {
        // Found by the chaos monkey: byte slicing a date field that holds a multi-byte character.
        assert!(parse_hl7_datetime("💥🔥ñ").is_none());
        assert!(parse_hl7_datetime("2026💥1020").is_none());
        // HL7 timezone offsets must convert to the true UTC instant rather than being stripped.
        assert_eq!(
            parse_hl7_datetime("20260701100000+0100").unwrap(),
            crate::time::utc(2026, 7, 1, 9, 0, 0)
        );
        assert_eq!(
            parse_hl7_datetime("202601151000-0500").unwrap(),
            crate::time::utc(2026, 1, 15, 15, 0, 0)
        );
        assert_eq!(
            parse_hl7_datetime("20260701100000+0000").unwrap(),
            crate::time::utc(2026, 7, 1, 10, 0, 0)
        );
        assert!(parse_hl7_datetime("20260701100000+9900").is_none());
        assert!(parse_hl7_datetime("20260701100000+01").is_none());
        assert!(parse_hl7_datetime("2026070110:000+0100").is_none());
        let pid = seg(
            "PID",
            &["1", "", "MRN1", "", "Name^Given", "", "💥🔥ñ💥🔥ñ"],
        );
        let _ = pid_to_person_create(&pid);
    }

    fn mfe(event: &str, id: &str) -> Segment {
        seg("MFE", &[event, "", "", id])
    }

    #[test]
    fn test_staff_master_row_is_read_into_a_worker() {
        let stf = seg(
            "STF",
            &[
                "S9",
                "",
                "Okafor^Ada^Marie",
                "",
                "f",
                "19800229001500+1300",
                "A",
            ],
        );
        let s = parse_mfe_stf(&mfe(" mup ", " EMR-7 "), &stf).unwrap();
        assert_eq!(s.event_code, "MUP");
        assert_eq!(s.staff_id, "EMR-7");
        assert_eq!((s.family.as_str(), s.given.as_str()), ("Okafor", "Ada"));
        assert_eq!(s.middle.as_deref(), Some("Marie"));
        assert_eq!(s.gender.as_deref(), Some("female"));
        assert_eq!(s.birth_date.as_deref(), Some("1980-02-29"));
        assert!(s.active);
    }

    #[test]
    fn test_staff_id_falls_back_to_stf_1_and_is_required() {
        let stf = seg("STF", &["S9", "", "Okafor^Ada"]);
        assert_eq!(parse_mfe_stf(&mfe("MAD", ""), &stf).unwrap().staff_id, "S9");
        let none = seg("STF", &["  ", "", "Okafor^Ada"]);
        assert!(parse_mfe_stf(&mfe("MAD", ""), &none).is_err());
        let null = "\"\"";
        assert_eq!(
            parse_mfe_stf(&mfe("MAD", null), &stf).unwrap().staff_id,
            "S9"
        );
        assert!(parse_mfe_stf(&mfe("MAD", null), &seg("STF", &[null])).is_err());
    }

    #[test]
    fn test_staff_event_code_must_be_a_master_file_action() {
        let stf = seg("STF", &["S9", "", "Okafor^Ada"]);
        assert!(parse_mfe_stf(&mfe("MXX", "1"), &stf).is_err());
        assert!(parse_mfe_stf(&mfe("", "1"), &stf).is_err());
        assert_eq!(
            parse_mfe_stf(&mfe("mdl", "1"), &stf).unwrap().event_code,
            "MDL"
        );
    }

    #[test]
    fn test_staff_gender_birth_date_and_active_variants() {
        let row = |gender: &str, born: &str, active: &str| {
            let stf = seg("STF", &["S9", "", "A^B", "", gender, born, active]);
            parse_mfe_stf(&mfe("MAD", "1"), &stf).unwrap()
        };
        assert_eq!(row("M", "", "").gender.as_deref(), Some("male"));
        assert_eq!(row("O", "", "").gender.as_deref(), Some("other"));
        assert_eq!(row("U", "", "").gender.as_deref(), Some("unknown"));
        assert_eq!(row("Z", "", "").gender.as_deref(), Some("unknown"));
        assert_eq!(row("", "", "").gender, None);
        assert_eq!(
            row("", "19800105", "").birth_date.as_deref(),
            Some("1980-01-05")
        );
        assert_eq!(row("", "\"\"", "").birth_date, None);
        for invalid in [
            "1980010",
            "19800x05",
            "198001é5",
            "19800231",
            "19800105extra",
        ] {
            let stf = seg("STF", &["S9", "", "A^B", "", "", invalid]);
            let err = parse_mfe_stf(&mfe("MAD", "1"), &stf)
                .unwrap_err()
                .to_string();
            assert!(err.contains("STF-6") && !err.contains(invalid), "{err}");
        }
        assert!(row("", "", "A").active);
        assert!(!row("", "", "I").active);
        assert!(!row("", "", "inactive").active);
        assert_eq!(row("", "", "").middle, None);
    }

    #[test]
    fn test_location_master_row_is_read_into_a_bed() {
        let loc = seg("LOC", &["WARD1^R2^B3", " Bed three "]);
        let l = parse_mfe_loc(&mfe("mad", "x"), &loc).unwrap();
        assert_eq!(l.event_code, "MAD");
        assert_eq!(l.bed_code, "B3");
        assert_eq!(l.room_code.as_deref(), Some("R2"));
        assert_eq!(l.bed_name.as_deref(), Some("Bed three"));
    }

    #[test]
    fn test_location_room_and_name_are_optional_but_the_bed_is_not() {
        let loc = seg("LOC", &["WARD1^^B3"]);
        let l = parse_mfe_loc(&mfe("MUP", "x"), &loc).unwrap();
        assert_eq!((l.room_code, l.bed_name), (None, None));
        assert!(parse_mfe_loc(&mfe("MUP", "x"), &seg("LOC", &["WARD1^R2"])).is_err());
        assert!(parse_mfe_loc(&mfe("MUP", "x"), &seg("LOC", &["WARD1^R2^ "])).is_err());
        assert!(parse_mfe_loc(&mfe("???", "x"), &loc).is_err());
        for bad in ["W^R^\"\"", "W^R^B^&1.2.3&ISO"] {
            assert!(parse_mfe_loc(&mfe("MUP", "x"), &seg("LOC", &[bad])).is_err());
        }
    }

    #[test]
    fn test_pid_mrg_and_ft1_cover_optional_name_address_sex_and_error_branches() {
        // Blank first component in PID-3 and MRG-1 returns None.
        let blank_pid = seg("PID", &["1", "", "^check^scheme"]);
        assert_eq!(extract_mrn_from_pid(&blank_pid), None);
        let blank_mrg = seg("MRG", &["^check^scheme"]);
        assert_eq!(extract_mrn_from_mrg(&blank_mrg), None);

        // Full name with middle/suffix/prefix, sex O and U, and full 6-part address.
        let full_pid = seg(
            "PID",
            &[
                "1",
                "",
                "MRN-77",
                "",
                "Jones^Gareth^Owen^Jr^Dr",
                "",
                "19750412",
                "O",
                "",
                "",
                "1 High St^Flat 2^TownA^RegionB^10001^ZZ",
            ],
        );
        let created = pid_to_person_create(&full_pid);
        assert_eq!(created.fields["gender"], "other");
        assert_eq!(created.fields["name"]["prefix"][0], "Dr");
        assert_eq!(created.fields["name"]["suffix"][0], "Jr");
        assert_eq!(created.fields["addresses"][0]["line2"], "Flat 2");
        assert_eq!(created.fields["addresses"][0]["state"], "RegionB");
        assert_eq!(created.fields["addresses"][0]["country"], "ZZ");

        // Sex U -> unknown; whitespace-only name and address components are omitted.
        let sparse_pid = seg(
            "PID",
            &["1", "", "", "", "^^^^", "", "", "U", "", "", "^^^^^"],
        );
        let sparse = pid_to_person_create(&sparse_pid);
        assert_eq!(sparse.fields["gender"], "unknown");
        assert!(!sparse.fields.contains_key("name"));
        assert!(!sparse.fields.contains_key("addresses"));

        // FT1 missing currency and label() with None set_id.
        let missing_currency = seg(
            "FT1",
            &["", "", "", "", "", "CG", "C01", "Exam", "", "", "45.00"],
        );
        assert!(parse_ft1(&missing_currency).is_err());
        let ok_ft1 = seg(
            "FT1",
            &[
                "",
                "",
                "",
                "20260102030405-0500",
                "",
                "CG",
                "C01",
                "Exam",
                "",
                "",
                "45.00^GBP",
            ],
        );
        let parsed = parse_ft1(&ok_ft1).expect("valid FT1");
        assert_eq!(parsed.label(), "?");
        assert!(parsed.posted_at.is_some());
    }
}
