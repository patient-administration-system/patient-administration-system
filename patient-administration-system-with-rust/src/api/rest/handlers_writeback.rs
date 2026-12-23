//! REST handlers for the write-back API (CAP-2): a patient's reply changes the appointment now.

use axa::extract::{Json, Path};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, header},
};

use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::handlers::ok_json;
use crate::api::rest::handlers::{HandlerResult, error_to_response, request_audit_ctx};
use crate::inbound::InboundText;
use crate::writeback::{MAX_BATCH, ReplyRequest};
use uuid::Uuid;

/// `POST /api/write-back/replies`: apply one reply. A reply that cannot be applied for a
/// deterministic reason is still `200` with `status: "rejected"` and a `reject_reason`: the sender
/// should not retry it. Malformed input is `400`; a reused `message_id` is `409`.
#[utoipa::path(
    post,
    path = "/api/write-back/replies",
    tag = "Write back",
    request_body = ReplyRequest,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::writeback::ReplyResult>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn post_reply(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ReplyRequest>,
) -> HandlerResult {
    match state
        .writeback
        .apply(req, &request_audit_ctx(&headers))
        .await
    {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/write-back/batch`: the fallback when replies arrive as a file. The body is a JSON
/// array of replies, or CSV (`Content-Type: text/csv`) with the header
/// `message_id,action,appointment_id,person_id,channel,barrier_code,new_slot_id,received_at`.
/// Each row is applied independently and reported; at most 1000 rows.
#[utoipa::path(
    post,
    path = "/api/write-back/batch",
    tag = "Write back",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::writeback::BatchItem>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn post_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> HandlerResult {
    let is_csv = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/csv"));
    let parsed: Result<Vec<ReplyRequest>, Error> = if is_csv {
        parse_csv(&body)
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| Error::validation(format!("body is not a JSON array of replies: {e}")))
    };
    let reqs = match parsed {
        Ok(r) => r,
        Err(e) => return error_to_response(e),
    };
    match state
        .writeback
        .apply_batch(reqs, &request_audit_ctx(&headers))
        .await
    {
        Ok(items) => ok_json(items),
        Err(e) => error_to_response(e),
    }
}

/// Parse a CSV batch. Blank optional columns are absent; an unreadable row fails the whole file,
/// because a half-understood file is worse than a refused one.
pub fn parse_csv(body: &[u8]) -> Result<Vec<ReplyRequest>, Error> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(body);
    let mut out = Vec::new();
    for (i, row) in reader.deserialize::<ReplyRequest>().enumerate() {
        if out.len() >= MAX_BATCH {
            return Err(Error::validation(format!(
                "a batch may carry at most {MAX_BATCH} replies"
            )));
        }
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "RCA-EXC-2: `i` indexes a row already read, and the row count was checked against MAX_BATCH just above, so `i + 1` cannot overflow"
        )]
        out.push(row.map_err(|e| Error::validation(format!("CSV row {}: {e}", i + 1)))?);
    }
    Ok(out)
}

/// `POST /api/write-back/texts`: a carrier hands over a raw inbound text (PILOT-4). The answer says what
/// was done and the text to send back, or none (never to an unmatched or shared number).
#[utoipa::path(
    post,
    path = "/api/write-back/texts",
    tag = "Write back",
    request_body = InboundText,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::inbound::InboundOutcome>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn post_text(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<InboundText>,
) -> HandlerResult {
    match state
        .inbound
        .handle(req, &request_audit_ctx(&headers))
        .await
    {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/inbound-texts/open`: replies nobody could act on, for the booking team.
#[utoipa::path(
    get,
    path = "/api/inbound-texts/open",
    tag = "Inbound texts",
    params(crate::paging::PageQuery),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::inbound::StaffItem>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn open_texts(
    State(state): State<AppState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> HandlerResult {
    let page = match crate::paging::Page::new(&uri, 200) {
        Ok(p) => p,
        Err(e) => return error_to_response(e),
    };
    match state.inbound.staff_list(page.rows()).await {
        Ok(r) => crate::api::rest::handlers::ok_cursor_page(&page, r),
        Err(e) => error_to_response(e),
    }
}

/// An inbound text a person has dealt with.
#[derive(Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct TextHandled {
    pub handled: bool,
}

/// `POST /api/inbound-texts/{id}/handled`: a person dealt with it.
#[utoipa::path(
    post,
    path = "/api/inbound-texts/{id}/handled",
    tag = "Inbound texts",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<TextHandled>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn text_handled(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<Uuid>,
) -> HandlerResult {
    let ctx = crate::api::rest::handlers::request_audit_ctx(&headers);
    // RCA-DECL-1: no caller named is a blank name, which is refused.
    let who = ctx.user_id.clone().unwrap_or(String::new());
    match state.inbound.mark_handled(id, &who, &ctx).await {
        Ok(true) => ok_json(TextHandled { handled: true }),
        Ok(false) => error_to_response(Error::not_found("no open inbound text with that id")),
        Err(e) => error_to_response(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str =
        "message_id,action,appointment_id,person_id,channel,barrier_code,new_slot_id,received_at\n";
    const A: &str = "11111111-1111-1111-1111-111111111111";
    const P: &str = "22222222-2222-2222-2222-222222222222";
    const S: &str = "33333333-3333-3333-3333-333333333333";

    #[test]
    fn test_csv_parses_each_action_and_leaves_blank_columns_absent() {
        let csv = format!(
            "{HEADER}m1,confirm,{A},{P},sms,,,\nm2,cancel,{A},{P},whatsapp,work,,2026-10-18T09:00:00Z\nm3,rebook,{A},{P},sms,,{S},\n"
        );
        let rows = parse_csv(csv.as_bytes()).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows[0].barrier_code.is_none() && rows[0].new_slot_id.is_none());
        assert!(rows[1].barrier_code.is_some() && rows[1].received_at.is_some());
        assert_eq!(
            rows[2].new_slot_id.map(|u| u.to_string()).as_deref(),
            Some(S)
        );
    }

    #[test]
    fn test_csv_refuses_the_whole_file_on_one_bad_row() {
        let csv = format!("{HEADER}m1,confirm,{A},{P},sms,,,\nm2,explode,{A},{P},sms,,,\n");
        let err = parse_csv(csv.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("row 2"), "{err}");
    }

    #[test]
    fn test_csv_refuses_an_unknown_barrier_code() {
        let csv = format!("{HEADER}m1,cancel,{A},{P},sms,too_busy,,\n");
        assert!(parse_csv(csv.as_bytes()).is_err());
    }

    #[test]
    fn test_csv_refuses_batch_exceeding_max_batch() {
        let mut csv = String::from(HEADER);
        for i in 0..=MAX_BATCH {
            csv.push_str(&format!("m{i},confirm,{A},{P},sms,,,\n"));
        }
        let err = parse_csv(csv.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("at most"), "{err}");
    }
}
