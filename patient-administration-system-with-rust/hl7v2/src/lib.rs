//! The HL7 v2 codec of the Patient Administration System: reading and writing messages, batches and
//! acknowledgements, escaping, and taking the personal data out of a message for a log.
//!
//! Pure: no web, database, async runtime or clock setting (`tests/qual52_domain_boundary_test.rs` in the server
//! crate keeps them out). The message model, parsing and rendering are the `er7` crate's. The server re-exports
//! everything here under `hl7v2::` and adds what needs its own types: segments built from a person or an
//! appointment, PID, STF and LOC translation, routing, duplicate detection and the MLLP listener. A crate of its
//! own so that the fuzz targets build without the server (QUAL-51, QUAL-52).

#![cfg_attr(not(test), forbid(unsafe_code))]
// Production code handles every failure; tests may unwrap (QUAL-12).
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::indexing_slicing,
        clippy::string_slice,
        clippy::panic_in_result_fn,
        clippy::unwrap_in_result,
        // RCA-ENF-3: an arithmetic operation that can overflow is checked, or carries a written proof (RCA-EXC-2).
        clippy::arithmetic_side_effects,
        // RCA-CONV-1, RCA-CONV-2: a numeric conversion is lossless (`From`), checked (`TryFrom`), or carries a written proof.
        clippy::as_conversions,
        clippy::cast_lossless,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        // RCA-DIV-3: a division that drops its remainder says so. RCA-ENF-1: a number's type is written, not guessed.
        clippy::integer_division,
        clippy::modulo_arithmetic,
        clippy::default_numeric_fallback,
        // RCA-FLT-1, RCA-FLT-2: floats are for statistics, each with its reason; money is never one.
        clippy::float_arithmetic,
        clippy::float_cmp,
        clippy::lossy_float_literal,
        // RCA-EXC-6: an exception is expected, with its reason, so it is reported when it is no longer needed.
        clippy::allow_attributes
    )
)]

pub mod ack;
pub mod batch;
pub mod encoder;
pub mod escape;
pub mod parser;
pub mod redact;

pub use ack::{AckCode, ack};
pub use batch::{
    Batch, BatchInbound, MAX_BATCH_MESSAGES, encode_batch_ack, looks_like_batch, parse_batch,
};
pub use encoder::encode_message;
pub use escape::{escape_value, unescape_value};
pub use parser::parse_message;

/// A refusal is the domain crate's error, which the server turns into its own variant of the same name.
pub use patient_administration_system_domain::{Error, Result};

/// The message model is the `er7` crate's.
pub use er7::{Message, Segment, Separators};

/// Read a segment's fields as the wire text, the way the mapping code wants them (still escaped, with its
/// `^`, `~` and `&`). Index 1 is the first field, as HL7 numbers them; anything absent is `""`.
pub trait SegmentRead {
    /// The whole text of field `n`.
    fn raw(&self, n: usize) -> String;
    /// The text of component `c` of field `n`.
    fn component_text(&self, n: usize, c: usize) -> String;
}

impl SegmentRead for Segment {
    fn raw(&self, n: usize) -> String {
        let separators = Separators::default();
        match n.checked_sub(1).and_then(|i| self.fields.get(i)) {
            Some(field) => field.to_er7(&separators),
            // HL7 v2: a field the sender left out reads as an empty field, so absent is the empty text.
            None => String::new(),
        }
    }

    fn component_text(&self, n: usize, c: usize) -> String {
        let separators = Separators::default();
        self.component(n, c)
            .map(|x| x.to_er7(&separators))
            // RCA-DECL-1: an absent component reads as blank text (HL7 v2 empty field).
            .unwrap_or(String::new())
    }
}

/// Build a segment from its fields' wire text. For `MSH` pass the fields in HL7 order, so the first is the
/// field separator and the second the encoding characters.
pub fn segment(name: &str, fields: Vec<String>) -> Segment {
    let separators = Separators::default();
    let mut text = name.to_string();
    if let (true, [separator, encoding, rest @ ..]) = (name == "MSH", fields.as_slice()) {
        text.push_str(separator);
        text.push_str(encoding);
        for f in rest {
            text.push('|');
            text.push_str(f);
        }
    } else {
        for f in &fields {
            text.push('|');
            text.push_str(f);
        }
    }
    er7::parse_with(&text, separators)
        .segments
        .into_iter()
        .next()
        .unwrap_or(Segment {
            name: name.to_string(),
            fields: Vec::new(),
        })
}

/// A message of the given segments with the standard delimiters.
pub fn message(segments: Vec<Segment>) -> Message {
    Message {
        separators: Separators::default(),
        segments,
    }
}
