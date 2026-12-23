//! HL7 v2 message parsing, encoding, and mapping to PAS domain types. The message model, parsing,
//! escaping and rendering are the `er7` crate's; this module adds the PAS mappings and the transport
//! around it (MLLP, routing, the listener). What needs no server type (parsing, batches, acknowledgements,
//! escaping, redaction) is the `patient-administration-system-hl7v2` crate, re-exported here (QUAL-52).
//!
//! Pipe-delimited messages with the standard delimiter set `|^~\&`. Supported segments: `MSH`, `EVN`, `PID`, `PV1`. Supported
//! message types for round-trip mapping: `ADT^A01` (admit), `ADT^A03`
//! (discharge), `ADT^A28` (add person info). Other message types parse to
//! the generic [`Message`] structure but are not mapped to domain objects.
//!
//! Wire format primer:
//!
//! ```text
//! MSH|^~\&|SENDING_APP|FAC|RECV_APP|FAC|20260523120000||ADT^A01|MSG001|P|2.5
//! EVN|A01|20260523120000
//! PID|1||MRN-001^^^FAC^MR||Doe^Jane^Marie||19900115|F|||123 Elm^^Springfield^IL^62701^US||(555)555-0100
//! PV1|1|I|WARD1^ROOM1^BED1|||||||||||||||VISIT001
//! ```
//!
//! - Segments separated by `\r` (the HL7 convention; this module also accepts
//!   `\n` and `\r\n` on the read path).
//! - Fields separated by `|`.
//! - Components separated by `^`.
//! - Subcomponents separated by `&`.
//! - Repetitions separated by `~`.
//!
//! Field numbering follows the HL7 convention: `PID-5` is the *fifth* field of
//! the segment, which means `segment.raw(5)` returns it. For MSH, field 1
//! is the field separator itself; field 2 is the encoding characters
//! (`^~\&`).

pub mod charset;
pub mod dedupe;
pub mod encode;
pub mod listener;
pub mod mllp;
pub mod person_match;
pub mod person_update;
pub mod pid_translation;
pub mod routing;

// `ack` is both the module and the function of that name.
pub use patient_administration_system_hl7v2::{
    AckCode, Batch, BatchInbound, MAX_BATCH_MESSAGES, Message, Segment, SegmentRead, Separators,
    ack, batch, encode_batch_ack, encode_message, encoder, escape, escape_value, looks_like_batch,
    message, parse_batch, parse_message, parser, redact, segment, unescape_value,
};

pub use encode::{
    EncodeContext, ReferralRef, encode_adt, encode_siu, encode_siu_for_referral, fmt_ts,
};
pub use listener::MllpServer;

// NOTE: there is no general `mapping` module. PID/STF/MFE shape conversion happens in `pid_translation` and
// in the handlers, which translate between the upstream `Person` / `Worker` JSON and the HL7 v2 wire format.
