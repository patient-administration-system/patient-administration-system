//! When a request was received, which is what "now" stands for in its body (NFR-42): see
//! [`crate::entry_time`]. The instant is taken once, so every "now" in one request is the same.

use std::future::{Future, poll_fn};

use axum::{extract::Request, middleware::Next, response::Response};
use jiff::Timestamp;

pub async fn received_at_middleware(req: Request, next: Next) -> Response {
    let at = Timestamp::now();
    let mut work = Box::pin(next.run(req));
    poll_fn(|cx| crate::entry_time::with_received(at, || work.as_mut().poll(cx))).await
}
