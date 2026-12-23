//! The character set of an inbound message (FND-27, FR-271).
//!
//! A message that is valid UTF-8 is read as UTF-8, whatever MSH-18 says: text in an older set that also happens to be
//! valid UTF-8 is, in practice, UTF-8 with a wrong MSH-18. Any other message is read in the ISO 8859 set its MSH-18
//! names, or refused. A byte is never replaced: a name with a replacement character in it is a wrong name.

use super::ack::{AckCode, Inbound, ack_to};
use super::{SegmentRead, parse_message};
use encoding_rs::Encoding;
use std::borrow::Cow;

/// A message whose text cannot be read, with the acknowledgement that says so: an AE, because nothing was stored and the
/// sender can send it again in a set we read.
pub struct Unreadable {
    pub ack: String,
}

/// The text of `bytes`, in the character set the message is in.
pub fn decode(bytes: &[u8]) -> Result<Cow<'_, str>, Unreadable> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok(Cow::Borrowed(text));
    }
    // Only for the header, which is plain letters and digits. A batch has its messages after its own header.
    let rough = String::from_utf8_lossy(bytes);
    let header = rough
        .find("MSH|")
        .and_then(|at| rough.get(at..))
        .and_then(|message| parse_message(message).ok());
    let named = header
        .as_ref()
        .and_then(|m| m.segment("MSH"))
        .map(|msh| msh.raw(18))
        .and_then(|sets| sets.split('~').next().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty());
    if let Some(text) = named.as_deref().and_then(|name| in_set(bytes, name)) {
        return Ok(Cow::Owned(text));
    }
    let inbound = header.as_ref().map_or_else(Inbound::unknown, Inbound::of);
    Err(Unreadable {
        ack: ack_to(
            &inbound,
            AckCode::AppError,
            Some(
                "the text is not UTF-8 and not in the character set MSH-18 names (UNICODE UTF-8, or 8859/1 to 8859/15)",
            ),
        ),
    })
}

/// `bytes` in the set HL7 table 0211 calls `name`, when that is an ISO 8859 set and every byte has a meaning in it.
fn in_set(bytes: &[u8], name: &str) -> Option<String> {
    let part: u8 = name.strip_prefix("8859/")?.parse().ok()?;
    let set = Encoding::for_label(format!("iso-8859-{part}").as_bytes())?;
    let text = set.decode_without_bom_handling_and_without_replacement(bytes)?;
    // A byte that is only a control code in the set is not text: the message is in some other set.
    (!text.chars().any(|c| ('\u{80}'..='\u{9f}').contains(&c))).then(|| text.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(set: &str, name: &[u8]) -> Vec<u8> {
        let mut m =
            format!("MSH|^~\\&|EMR|W|PAS|H|20260105||ADT^A28|M-1|P|2.5||||||{set}\rPID|1||9||")
                .into_bytes();
        m.extend_from_slice(name);
        m.push(b'\r');
        m
    }

    #[test]
    fn utf8_is_read_whatever_is_declared() {
        for set in ["", "UNICODE UTF-8", "8859/1"] {
            let m = message(set, "Siân".as_bytes());
            assert!(decode(&m).is_ok_and(|t| t.contains("Siân")), "{set}");
        }
    }

    #[test]
    fn a_declared_older_set_is_read() {
        for (set, bytes, name) in [
            ("8859/1", &b"Si\xe2n"[..], "Siân"),
            ("8859/1", b"O\x92Neill", "O\u{2019}Neill"),
            ("8859/2", b"\xa3uk", "Łuk"),
            ("8859/15", b"B\xbduf", "Bœuf"),
            ("8859/1~UNICODE", b"Si\xe2n", "Siân"),
        ] {
            let m = message(set, bytes);
            assert!(decode(&m).is_ok_and(|t| t.contains(name)), "{set} {name}");
        }
    }

    #[test]
    fn anything_else_is_refused_with_an_answer_to_that_message() {
        for (set, bytes) in [
            ("", &b"Si\xe2n"[..]),
            ("UNICODE UTF-8", b"Si\xe2n"),
            ("ISO IR87", b"Si\xe2n"),
            ("8859/99", b"Si\xe2n"),
            ("8859/x", b"Si\xe2n"),
            ("8859/1", b"Si\x81n"),
        ] {
            let Err(no) = decode(&message(set, bytes)) else {
                panic!("{set} was read");
            };
            assert!(no.ack.contains("MSA|AE|M-1"), "{set}: {}", no.ack);
        }
        assert!(decode(b"\xff\xfe").is_err_and(|no| no.ack.contains("MSA|AE")));
    }
}
