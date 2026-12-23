//! "Now" at a time entry (NFR-42, TZ-3).
//!
//! Wherever a caller can give an instant, the word `now` (in any case) is accepted in its place. It means the
//! instant the PAS received the entry, and is saved as that instant: a [`Timestamp`] is UTC, so no time zone is
//! needed and nothing has to be set (NFR-41). Every `now` in one request is the same instant; the server says
//! which with [`with_received`].
//!
//! A request field takes it with `#[serde(deserialize_with = "…::entry_time::required")]`, or
//! `#[serde(default, deserialize_with = "…::entry_time::optional")]` where it may be left out.

use std::cell::Cell;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, de::Error as _};

thread_local! {
    static RECEIVED: Cell<Option<Timestamp>> = const { Cell::new(None) };
}

/// `at` to the microsecond, which is what the database keeps, so what is answered is what is saved. Cut, not
/// rounded: it is never later than `at`.
fn to_microsecond(at: Timestamp) -> Timestamp {
    Timestamp::from_microsecond(at.as_microsecond()).unwrap_or(at)
}

/// Run `f` as part of a request received at `at`.
pub fn with_received<R>(at: Timestamp, f: impl FnOnce() -> R) -> R {
    /// Puts the previous value back, also when `f` panics.
    struct Restore(Option<Timestamp>);
    impl Drop for Restore {
        fn drop(&mut self) {
            RECEIVED.set(self.0);
        }
    }
    let _restore = Restore(RECEIVED.replace(Some(to_microsecond(at))));
    f()
}

/// The instant `now` stands for: when the current request was received, or the clock outside a request.
pub fn received() -> Timestamp {
    RECEIVED
        .get()
        .unwrap_or_else(|| to_microsecond(Timestamp::now()))
}

/// Whether `s` is the word `now`.
pub fn is_now(s: &str) -> bool {
    s.trim().eq_ignore_ascii_case("now")
}

/// An entered instant: `now`, or a timestamp with its offset.
pub fn parse(s: &str) -> Result<Timestamp, jiff::Error> {
    if is_now(s) { Ok(received()) } else { s.parse() }
}

/// For a field that must be given.
pub fn required<'de, D: Deserializer<'de>>(d: D) -> Result<Timestamp, D::Error> {
    parse(&String::deserialize(d)?).map_err(D::Error::custom)
}

/// For a field that may be left out (use with `#[serde(default)]`).
pub fn optional<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Timestamp>, D::Error> {
    Option::<String>::deserialize(d)?
        .map(|s| parse(&s))
        .transpose()
        .map_err(D::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_is_the_instant_the_request_was_received_every_time_it_is_given() {
        let at: Timestamp = "2026-11-03T09:30:00.123456789Z".parse().unwrap();
        with_received(at, || {
            for word in ["now", "Now", " NOW "] {
                assert_eq!(
                    parse(word).unwrap().to_string(),
                    "2026-11-03T09:30:00.123456Z"
                );
            }
        });
        assert_ne!(
            received(),
            to_microsecond(at),
            "the clock again outside a request"
        );
        // A request inside another puts the outer one's instant back.
        let inner = Timestamp::UNIX_EPOCH;
        with_received(at, || {
            assert_eq!(with_received(inner, received), inner);
            assert_eq!(received(), to_microsecond(at));
        });
    }

    #[test]
    fn a_field_is_read_from_its_text_or_refused() {
        #[derive(Deserialize)]
        struct Entry {
            #[serde(deserialize_with = "required")]
            must: Timestamp,
            #[serde(default, deserialize_with = "optional")]
            may: Option<Timestamp>,
        }
        let read = |body: serde_json::Value| serde_json::from_value::<Entry>(body);
        let at: Timestamp = "2026-11-03T09:30:00Z".parse().unwrap();
        let both = with_received(at, || {
            read(serde_json::json!({ "must": "2026-11-03T10:00:00Z", "may": "now" }))
        })
        .unwrap();
        assert_eq!(both.must.to_string(), "2026-11-03T10:00:00Z");
        assert_eq!(both.may, Some(at));
        for none in [
            serde_json::json!({ "must": "now" }),
            serde_json::json!({ "must": "now", "may": null }),
        ] {
            assert_eq!(read(none).unwrap().may, None);
        }
        for bad in [
            serde_json::json!({}),
            serde_json::json!({ "must": null }),
            serde_json::json!({ "must": "later" }),
            serde_json::json!({ "must": "now", "may": "later" }),
        ] {
            assert!(read(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_timestamp_is_read_as_before_and_anything_else_is_refused() {
        assert_eq!(
            parse("2026-11-03T10:30:00+01:00").unwrap().to_string(),
            "2026-11-03T09:30:00Z"
        );
        for no in ["", "today", "now please", "2026-11-03"] {
            assert!(parse(no).is_err(), "{no}");
        }
    }
}
