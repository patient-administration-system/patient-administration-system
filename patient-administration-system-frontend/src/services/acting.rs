//! Who a request is for (FND-94).
//!
//! These pages have no sign-in of their own (AXA-3). A sign-in proxy in front of them knows the person, and names them in
//! a header; [`USER_HEADER`] says which. Every call to the PAS then carries that person, so its audit log says who looked
//! and who changed something. With the setting left out, the log says that nobody was named, which is the truth.

use axum::{
    extract::Request,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};

/// The setting that names the header, for example `X-Forwarded-User`. The proxy must remove what a browser sends in it.
pub const USER_HEADER: &str = "PAS_DASHBOARD_USER_HEADER";
/// Read by the PAS: the person a trusted service acts for.
const ON_BEHALF_OF: HeaderName = HeaderName::from_static("x-on-behalf-of");
/// What the audit log says when no person is known.
const NOBODY: HeaderValue = HeaderValue::from_static("operator pages (person not named)");

tokio::task_local! {
    static ACTING: HeaderValue;
}

/// The header the setting names, or `None` when it is left out.
///
/// # Errors
///
/// Fails when the setting is not the name of a header, so that a mistake stops the server and not the audit trail.
pub fn user_header(setting: Option<&str>) -> Result<Option<HeaderName>, String> {
    let Some(name) = setting.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    HeaderName::try_from(name)
        .map(Some)
        .map_err(|_| format!("{USER_HEADER}={name:?} is not the name of an HTTP header"))
}

/// The person in `headers`, when the header holds one readable name.
fn person(headers: &HeaderMap, name: &HeaderName) -> Option<HeaderValue> {
    let mut said = headers.get_all(name).iter();
    let (Some(one), None) = (said.next(), said.next()) else {
        return None;
    };
    let text = one.to_str().ok()?.trim();
    (!text.is_empty())
        .then(|| HeaderValue::from_str(text).ok())
        .flatten()
}

/// Serve the request as the person the proxy names. With the setting on, a page asked for with no person has not come
/// through the proxy, and is refused; the health checks and the static files are for anyone.
pub async fn track(header: Option<HeaderName>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let for_anyone = path.starts_with("/_health") || path.starts_with("/static/");
    let who = match &header {
        Some(name) if !for_anyone => match person(request.headers(), name) {
            Some(who) => who,
            None => {
                tracing::warn!("a page was asked for with no signed-in person; refused");
                return axa::Error::with_detail(StatusCode::FORBIDDEN, "Sign in to see this page.")
                    .into_response();
            }
        },
        _ => NOBODY,
    };
    ACTING.scope(who, next.run(request)).await
}

/// The header that tells the PAS who a call is for.
pub(super) fn on_behalf_of() -> HeaderMap {
    let who = ACTING.try_with(Clone::clone).unwrap_or(NOBODY);
    HeaderMap::from_iter([(ON_BEHALF_OF, who)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_is_a_header_or_nothing_and_never_a_mistake() {
        assert_eq!(user_header(None), Ok(None));
        assert_eq!(user_header(Some("  ")), Ok(None));
        let name = user_header(Some("X-Forwarded-User")).unwrap().unwrap();
        assert_eq!(name, "x-forwarded-user");
        assert!(
            user_header(Some("not a header"))
                .unwrap_err()
                .contains(USER_HEADER)
        );
    }

    #[test]
    fn one_readable_name_is_a_person_and_anything_else_is_not() {
        let name = HeaderName::from_static("x-forwarded-user");
        let with = |values: &[&str]| {
            let mut h = HeaderMap::new();
            for v in values {
                h.append(name.clone(), HeaderValue::from_bytes(v.as_bytes()).unwrap());
            }
            person(&h, &name)
        };
        assert_eq!(with(&[" ada "]).unwrap(), "ada");
        for none in [&[][..], &[""], &["  "], &["café"], &["ada", "eve"]] {
            assert!(with(none).is_none(), "{none:?}");
        }
    }
}
