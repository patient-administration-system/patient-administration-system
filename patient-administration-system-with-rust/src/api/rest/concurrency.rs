//! Optimistic concurrency (OFH-1, OFH-10, OFH-11, NFR-27): the version a caller read, and the check that it is
//! still current.
//!
//! # The idea
//!
//! Two people open the same record. One acts. The other, still looking at a view that is no longer true, acts
//! on it. Rather than hold a lock while a person looks at a screen (NFR-27 forbids that), every record has a
//! *version* and a write says which version it was based on. If the stored version has moved, the write is
//! refused and nothing changes (hazard H-15).
//!
//! # The version
//!
//! A record's version is its `updated_at`, to the microsecond (the precision the database keeps). A single
//! record in a response from `/api/appointments/`, `/api/waitlist/`, `/api/admissions/`, `/api/encounters/`,
//! `/api/beds/`, `/api/slots/`, `/api/suspicions/` or `/api/rtt/` carries it as `ETag: "<updated_at>"`. A write sends it back as `If-Match`:
//!
//! - absent: `428 PRECONDITION_REQUIRED`, nothing changed;
//! - `*`: any version (a caller that does not care says so; inbound HL7 v2 and FHIR writes are treated so);
//! - a version that is no longer current: `412 PRECONDITION_FAILED`, nothing changed;
//! - not a time: `400`.
//!
//! # Where the check runs
//!
//! Not in this module. The handler calls [`require_if_match`] to read the header, then passes the version to a
//! service method named `*_if_unchanged`. That method opens a transaction, locks the record's row
//! (`SELECT ... FOR UPDATE`) and calls [`is_current`] on what it found, **before** it changes anything. The lock
//! is what makes two simultaneous writers safe: the second waits, then sees the new `updated_at` and gets `412`.
//! A check made *outside* the transaction would leave a gap in which both pass.
//!
//! The lock is held only for the length of one transaction, never across requests.
//!
//! # What it does not cover
//!
//! The routes that check a version are listed in `spec/09-api-surface.md`. Every other write route is
//! last-writer-wins, and so are patients and practitioners, which this service only proxies.

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, header},
    middleware::Next,
    response::Response,
};
use jiff::Timestamp;

use crate::{Error, Result};

/// The tag for a version: the time to the microsecond, in quotes.
///
/// ```
/// use jiff::Timestamp;
/// use patient_administration_system::api::rest::concurrency::etag;
///
/// let t = patient_administration_system::time::utc(2026, 11, 2, 10, 0, 0);
/// assert_eq!(etag(t), "\"2026-11-02T10:00:00.000000Z\"");
/// ```
pub fn etag(updated_at: Timestamp) -> String {
    format!("\"{}\"", updated_at.strftime("%Y-%m-%dT%H:%M:%S%.6fZ"))
}

/// The version named in `If-Match`. `Ok(None)` means the caller said `*` (any version).
/// A missing header is `428`; a value that is not a time is `400`.
///
/// `what` names the record in the message the caller sees ("send If-Match with the appointment's ETag ...").
/// A weak tag (`W/"..."`) is accepted and treated as strong, because the version is compared exactly.
///
/// ```
/// use axum::http::{HeaderMap, HeaderValue, header};
/// use patient_administration_system::api::rest::concurrency::require_if_match;
///
/// let mut h = HeaderMap::new();
/// assert!(require_if_match(&h, "appointment").is_err(), "no header is 428");
///
/// h.insert(header::IF_MATCH, HeaderValue::from_static("*"));
/// assert_eq!(require_if_match(&h, "appointment").unwrap(), None, "any version");
///
/// h.insert(header::IF_MATCH, HeaderValue::from_static("\"2026-11-02T10:00:00.000000Z\""));
/// assert!(require_if_match(&h, "appointment").unwrap().is_some());
/// ```
pub fn require_if_match(headers: &HeaderMap, what: &str) -> Result<Option<Timestamp>> {
    let Some(raw) = headers.get(header::IF_MATCH) else {
        return Err(Error::precondition_required(format!(
            "send If-Match with the {what}'s ETag (its updated_at) to change it; read it first, or send * to overwrite"
        )));
    };
    let text = raw
        .to_str()
        .map_err(|_| Error::validation("If-Match is not text"))?
        .trim();
    if text == "*" {
        return Ok(None);
    }
    let text = text.strip_prefix("W/").unwrap_or(text).trim_matches('"');
    text.parse::<jiff::Timestamp>()
        .map(Some)
        .map_err(|_| Error::validation(format!("If-Match must be the {what}'s ETag")))
}

/// Is the stored version the one the caller read? `None` (sent `*`) always is.
///
/// Both sides are compared as whole microseconds. The database keeps microseconds, but a `Timestamp` made
/// in Rust carries nanoseconds, so comparing them as they are would call a record stale the moment it was
/// read back.
///
/// ```
/// use jiff::{SignedDuration, Timestamp};
/// use patient_administration_system::api::rest::concurrency::is_current;
///
/// let stored = Timestamp::now();
/// assert!(is_current(stored, Some(stored)));
/// assert!(is_current(stored, None), "`*` accepts any version");
/// assert!(!is_current(stored, Some(stored - SignedDuration::from_micros(1))));
/// ```
pub fn is_current(stored: Timestamp, seen: Option<Timestamp>) -> bool {
    seen.is_none_or(|s| s.as_microsecond() == stored.as_microsecond())
}

/// The id a versioned path names (`/api/appointments/{id}...`), if it is one.
///
/// This list is the set of record types that return an `ETag`. Adding a type here is only half of giving it a
/// version: its write routes must also take the lock and compare (see the module docs).
fn versioned_id(path: &str) -> Option<&str> {
    [
        "/api/appointments/",
        "/api/waitlist/",
        "/api/admissions/",
        "/api/encounters/",
        "/api/beds/",
        "/api/slots/",
        "/api/referrals/",
        "/api/coverages/",
        "/api/letter-templates/",
        "/api/standby/",
        "/api/suspicions/",
        "/api/rtt/",
    ]
    .iter()
    .find_map(|p| path.strip_prefix(p))
    .and_then(|rest| rest.split('/').next())
    .filter(|id| !id.is_empty())
}

/// Adds `ETag` to a successful JSON response that is the record the path names: `data` an object whose `id`
/// is the id in the path and which has a string `updated_at`. A response about something else (a transfer, a
/// new appointment from a rebook, a list) passes through untouched, so a tag is never the version of a
/// different record than the one the client asked about.
pub async fn etag_middleware(req: Request, next: Next) -> Response {
    // Only paths that name a versioned record are looked at; everything else passes straight through.
    let named = versioned_id(req.uri().path()).map(str::to_owned);
    let wanted = named.is_some()
        && matches!(
            *req.method(),
            Method::GET | Method::POST | Method::PUT | Method::PATCH
        );
    let res = next.run(req).await;
    if !wanted || !res.status().is_success() {
        return res;
    }
    let is_json = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if !is_json {
        return res;
    }
    // The body has to be read to find `data.id` and `data.updated_at`, then put back unchanged. 4 MiB is far more
    // than any one record; a larger body is dropped rather than buffered.
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = to_bytes(body, 4 * 1024 * 1024).await else {
        return Response::from_parts(parts, Body::empty());
    };
    if let Some(tag) = version_of(
        &bytes,
        named.as_deref().unwrap_or(""), /* RCA-DECL-1: no name matches no resource */
    )
    .and_then(|t| HeaderValue::from_str(&etag(t)).ok())
    {
        parts.headers.insert(header::ETAG, tag);
    }
    // The body was re-buffered, so any length the handler set is no longer to be trusted.
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(bytes))
}

/// The `updated_at` of the record in an envelope, if its `id` is `id`.
///
/// The `id` test is the safety of the whole tag: a response to `POST /api/appointments/{id}/rebook` holds two
/// *other* appointments, and a tag taken from either would be the version of a record the client did not ask
/// about. Only a body that is the very record the path names is tagged.
fn version_of(bytes: &[u8], id: &str) -> Option<Timestamp> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let data = v.get("data")?.as_object()?;
    (data.get("id")?.as_str()? == id).then_some(())?;
    let at = data.get("updated_at")?.as_str()?;
    at.parse::<jiff::Timestamp>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(v: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(v) = v {
            h.insert(header::IF_MATCH, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn a_missing_if_match_is_428_star_is_any_and_garbage_is_400() {
        assert!(matches!(
            require_if_match(&headers(None), "appointment"),
            Err(Error::PreconditionRequired(_))
        ));
        assert_eq!(require_if_match(&headers(Some("*")), "x").unwrap(), None);
        assert!(matches!(
            require_if_match(&headers(Some("\"nonsense\"")), "x"),
            Err(Error::Validation(_))
        ));
    }

    #[test]
    fn the_tag_round_trips_and_compares_to_the_microsecond() {
        let t = "2026-11-02T10:00:00.123456789Z"
            .parse::<jiff::Timestamp>()
            .unwrap();
        let seen = require_if_match(&headers(Some(&etag(t))), "x").unwrap();
        assert!(is_current(t, seen));
        assert!(is_current(t, None));
        assert!(!is_current(t + jiff::SignedDuration::from_micros(1), seen));
        let weak = format!("W/{}", etag(t));
        assert!(is_current(
            t,
            require_if_match(&headers(Some(&weak)), "x").unwrap()
        ));
    }

    #[test]
    fn only_the_record_the_path_names_has_a_version() {
        let one = br#"{"success":true,"data":{"id":"a","updated_at":"2026-11-02T10:00:00.5Z"}}"#;
        assert!(version_of(one, "a").is_some());
        assert!(
            version_of(one, "b").is_none(),
            "a record the path does not name has no tag"
        );
        assert!(
            version_of(
                br#"{"success":true,"data":[{"id":"a","updated_at":"2026-11-02T10:00:00Z"}]}"#,
                "a"
            )
            .is_none()
        );
        assert!(version_of(br#"{"success":true,"data":{"id":"a"}}"#, "a").is_none());
    }

    #[test]
    fn the_versioned_paths_are_appointments_waitlist_and_admissions() {
        assert_eq!(versioned_id("/api/appointments/abc"), Some("abc"));
        assert_eq!(versioned_id("/api/waitlist/abc/book"), Some("abc"));
        assert_eq!(versioned_id("/api/admissions/abc/discharge"), Some("abc"));
        assert_eq!(versioned_id("/api/encounters/abc/status"), Some("abc"));
        assert_eq!(versioned_id("/api/beds/abc/status"), Some("abc"));
        assert_eq!(versioned_id("/api/slots/abc/capacity"), Some("abc"));
        assert_eq!(versioned_id("/api/referrals/abc/close"), Some("abc"));
        assert_eq!(versioned_id("/api/coverages/abc"), Some("abc"));
        assert_eq!(versioned_id("/api/letter-templates/abc"), Some("abc"));
        assert_eq!(versioned_id("/api/standby/abc/book"), Some("abc"));
        assert_eq!(versioned_id("/api/patients/abc"), None);
        assert_eq!(versioned_id("/api/admissions/"), None);
    }

    #[tokio::test]
    async fn etag_middleware_skips_non_json_and_oversize_and_rejects_non_utf8_if_match() {
        use axum::{Router, middleware, routing::get};
        use tower::ServiceExt as _;

        let mut bad_h = HeaderMap::new();
        bad_h.insert(
            header::IF_MATCH,
            HeaderValue::from_bytes(&[0xff]).expect("raw bytes"),
        );
        assert!(require_if_match(&bad_h, "appointment").is_err());

        let app = Router::new()
            .route(
                "/api/appointments/plain",
                get(|| async { ([(header::CONTENT_TYPE, "text/plain")], "ok") }),
            )
            .route(
                "/api/appointments/huge",
                get(|| async {
                    let big = "a".repeat(4 * 1024 * 1024 + 64);
                    ([(header::CONTENT_TYPE, "application/json")], big)
                }),
            )
            .layer(middleware::from_fn(etag_middleware));

        let r1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/appointments/plain")
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert!(r1.headers().get(header::ETAG).is_none());

        let r2 = app
            .oneshot(
                Request::builder()
                    .uri("/api/appointments/huge")
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert!(r2.headers().get(header::ETAG).is_none());
    }
}
