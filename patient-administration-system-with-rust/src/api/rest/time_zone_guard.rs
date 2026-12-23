//! No time zone, no time entry (NFR-41, TZ-2).
//!
//! While `PAS_TIMEZONE` is not set, a POST, PUT or PATCH that carries a time is refused before any handler
//! sees it, so nothing is saved. A time is a date and time of day, or a time of day on its own, as a whole
//! value: in a JSON body at any depth, in a CSV or form field, or in the query. A date on its own is not a
//! time. Every HL7 v2 message carries times (MSH-7), so all are refused, with an `AE` acknowledgement so the
//! sender keeps the message and sends it again; `/api/hl7/v2/parse` stores nothing and is left alone.
//!
//! A time that arrives with its own UTC offset is refused too: the zone that governs it still says on which
//! clock it is shown and counted.
//!
//! An unrecognised zone name is a different thing, an error: the server does not start with one
//! (`config::env::validate`), and if the setting changes in a running process the same error is answered here.

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::inbound::messages::{TIME_ZONE_NEEDED, timezone};

/// The largest body read to look for a time; a larger one is refused while there is no zone.
const MAX_BODY: usize = 4 * 1024 * 1024;

/// Whether `s` is, as a whole, a date and time of day (`2026-11-03T09:30`, with any seconds and offset) or a
/// time of day (`09:30`, `09:30:00`).
fn is_time(s: &str) -> bool {
    /// `pattern` matches the start of `s` (`d` is a digit, `T` a `T` or a space): what follows it.
    fn after<'a>(s: &'a str, pattern: &str) -> Option<&'a str> {
        let mut rest = s.chars();
        for p in pattern.chars() {
            let c = rest.next()?;
            let ok = match p {
                'd' => c.is_ascii_digit(),
                'T' => matches!(c, 'T' | 't' | ' '),
                other => c == other,
            };
            if !ok {
                return None;
            }
        }
        Some(rest.as_str())
    }
    let s = s.trim();
    let Some(tail) = after(s, "dddd-dd-ddTdd:dd").or_else(|| after(s, "dd:dd")) else {
        return false;
    };
    // Seconds, a fraction, an offset and a bracketed zone name, and nothing else: not a sentence.
    let tail = tail.split_once('[').map_or(tail, |(before, _)| before);
    tail.chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ':' | '.' | '+' | '-' | 'Z' | 'z' | ' '))
        && !tail.trim_start().contains(' ')
}

fn json_has_time(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(s) => is_time(s),
        serde_json::Value::Array(items) => items.iter().any(json_has_time),
        serde_json::Value::Object(map) => map.values().any(json_has_time),
        _ => false,
    }
}

/// CSV, form fields and query strings: each field on its own.
fn fields_have_time(text: &str) -> bool {
    text.split([',', '\n', '\r', '&', '=', '"', ';']).any(|f| {
        let f = f.replace("%3A", ":").replace("%3a", ":");
        is_time(&f) || is_time(&f.replace('+', " ")) || is_time(&f.replace("%20", " "))
    })
}

fn body_has_time(bytes: &[u8]) -> bool {
    match serde_json::from_slice::<serde_json::Value>(bytes) {
        Ok(v) => json_has_time(&v),
        Err(_) => fields_have_time(&String::from_utf8_lossy(bytes)),
    }
}

fn refusal(error: &crate::Error) -> Response {
    match error {
        crate::Error::Unprocessable(_) => crate::api::problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "time_zone_required",
            format!("{TIME_ZONE_NEEDED}; nothing was saved"),
        )
        .into_response(),
        other => {
            crate::api::rest::handlers::error_to_response(crate::Error::config(other.to_string()))
                .into_response()
        }
    }
}

/// The acknowledgement for an HL7 v2 message that cannot be taken: `AE`, so it is sent again.
fn hl7_refusal(bytes: &[u8]) -> Response {
    let body = String::from_utf8_lossy(bytes);
    let inbound = crate::hl7v2::parse_message(&body)
        .map(|m| crate::hl7v2::ack::Inbound::of(&m))
        .unwrap_or_else(|_| crate::hl7v2::ack::Inbound::unknown());
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        crate::hl7v2::ack::ack_to(
            &inbound,
            crate::hl7v2::AckCode::AppError,
            Some(TIME_ZONE_NEEDED),
        ),
    )
        .into_response()
}

pub async fn time_zone_guard_middleware(req: Request, next: Next) -> Response {
    if !matches!(*req.method(), Method::POST | Method::PUT | Method::PATCH) {
        return next.run(req).await;
    }
    let Err(error) = timezone().map_err(crate::Error::from) else {
        return next.run(req).await;
    };
    let (parts, body) = req.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_BODY).await else {
        return refusal(&error);
    };
    let path = parts.uri.path();
    if path.starts_with("/api/hl7/v2/") && path != "/api/hl7/v2/parse" {
        tracing::warn!(target: "pas::time_zone", "HL7 v2 message not taken: {error}");
        return hl7_refusal(&bytes);
    }
    if body_has_time(&bytes) || parts.uri.query().is_some_and(fields_have_time) {
        tracing::warn!(
            target: "pas::time_zone",
            method = %parts.method,
            route = %crate::api::rest::loop_guard::route_of(path),
            "time not taken: {error}"
        );
        return refusal(&error);
    }
    next.run(Request::from_parts(parts, Body::from(bytes)))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Even text that is not HL7 gets an answer its sender can read.
    #[tokio::test]
    async fn something_that_is_not_hl7_is_still_answered_with_an_ae() {
        let body = to_bytes(hl7_refusal(b"not hl7 \xff").into_body(), MAX_BODY)
            .await
            .unwrap();
        let ack = String::from_utf8(body.to_vec()).unwrap();
        assert!(ack.starts_with("MSH|") && ack.contains("MSA|AE|"), "{ack}");
    }

    #[test]
    fn a_time_is_told_from_a_date_a_number_and_a_sentence() {
        for yes in [
            "2026-11-03T09:30:00Z",
            "2026-11-03T09:30",
            "2026-11-03 09:30:00",
            "2026-11-03T09:30:00.123456+01:00",
            "2026-11-03T09:30:00+01:00[Europe/Paris]",
            "09:30",
            "09:30:00",
        ] {
            assert!(is_time(yes), "{yes}");
        }
        for no in [
            "",
            "2026-11-03",
            "9",
            "943 476 5919",
            "Seen at 09:30",
            "09:30 clinic was cancelled",
            "2026-11-03T09:30 and again later",
            "urn:uuid:5f0c",
        ] {
            assert!(!is_time(no), "{no}");
        }
    }

    #[test]
    fn a_time_is_found_in_json_at_any_depth_and_in_csv_and_form_fields() {
        for yes in [
            r#"{"a":{"b":[{"start":"2026-11-03T09:30:00Z"}]}}"#,
            r#"["09:00:00"]"#,
            "message_id,received_at\nm1,2026-11-03T09:30:00Z\n",
            "Body=YES&DateSent=2026-11-03T09%3A30%3A00Z",
        ] {
            assert!(body_has_time(yes.as_bytes()), "{yes}");
        }
        for no in [
            "",
            r#"{"date_of_birth":"1980-02-29","note":"call after lunch","n":930}"#,
            "From=%2B447700900000&Body=YES",
        ] {
            assert!(!body_has_time(no.as_bytes()), "{no}");
        }
    }
}
