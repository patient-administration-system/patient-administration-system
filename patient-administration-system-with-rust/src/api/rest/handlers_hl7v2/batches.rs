//! Part of [`super`]: batches.

use super::*;
use crate::api::rest::user_auth::RequestAuth;

/// May this caller send `msg` to its own path? The middleware sees only the batch's path (FR-289). No `auth` is a caller
/// the middleware does not check, for whom the batch and the message are alike.
fn may_send(auth: Option<&RequestAuth>, msg: &crate::hl7v2::Message) -> bool {
    let (code, event) = crate::hl7v2::routing::message_type(msg);
    match (auth, crate::hl7v2::routing::path_for(&code, &event)) {
        (Some(auth), Some(path)) => auth.allows(&axum::http::Method::POST, path),
        // A type with no path is refused as unsupported.
        _ => true,
    }
}

pub(super) async fn dispatch_inner_to_ack_body(
    state: &AppState,
    headers: &HeaderMap,
    msg: &crate::hl7v2::Message,
) -> String {
    let body = encode_message(msg);
    // The same pairs as `crate::hl7v2::routing::ROUTES`; each arm calls the handler that table names.
    let (code, event) = crate::hl7v2::routing::message_type(msg);
    // Each message in a batch is recognised on its own, as it would be sent alone (NFR-31, HUB-2).
    let inbound = Inbound::of(msg);
    macro_rules! call {
        ($handler:ident) => {{
            let (to, with, body) = (state.clone(), headers.clone(), body.clone());
            crate::hl7v2::dedupe::guarded(&state.db, &inbound, async move {
                let resp = $handler(State(to), with, body).await.into_response();
                let (_, body_box) = resp.into_parts();
                // An answer that cannot be read is logged and is a blank ACK for that message (RCA-IN-6).
                let bytes = match axum::body::to_bytes(body_box, 1024 * 1024).await {
                    Ok(b) => b,
                    Err(e) => {
                        tracing::error!("a batch message's ACK could not be read: {e}");
                        return String::new();
                    }
                };
                String::from_utf8(bytes.to_vec()).unwrap_or_else(|e| {
                    tracing::error!("a batch message's ACK is not UTF-8: {e}");
                    String::new()
                })
            })
            .await
        }};
    }
    match (code.as_str(), event.as_str()) {
        ("ADT", "A01") => call!(admit),
        ("ADT", "A02") => call!(transfer),
        ("ADT", "A03") => call!(discharge),
        ("ADT", "A04") => call!(register),
        ("ADT", "A05") => call!(pre_admit),
        ("ADT", "A06") => call!(change_to_inpatient),
        ("ADT", "A07") => call!(change_to_outpatient),
        ("ADT", "A08") => call!(update),
        ("ADT", "A11") => call!(cancel_admit),
        ("ADT", "A12") => call!(cancel_transfer),
        ("ADT", "A13") => call!(cancel_discharge),
        ("ADT", "A21") => call!(leave_start),
        ("ADT", "A22") => call!(leave_end),
        ("ADT", "A23") => call!(delete_patient),
        ("ADT", "A28") => call!(add_person),
        ("ADT", "A31") => call!(update_person),
        ("ADT", "A38") => call!(cancel_pre_admit),
        ("ADT", "A40") => call!(merge),
        ("DFT", "P03") => call!(dft),
        ("SIU", "S12") => call!(schedule_book),
        ("SIU", "S13") => call!(schedule_reschedule),
        ("SIU", "S14") => call!(schedule_modify),
        ("SIU", "S15") => call!(schedule_cancel),
        ("SIU", "S17") => call!(schedule_delete),
        ("SIU", "S26") => call!(schedule_no_show),
        ("MFN", "M02") => call!(mfn_staff),
        ("MFN", "M05") => call!(mfn_location),
        // A type the PAS does not handle is refused, never treated as an add-person (until 2026-11-17 it was).
        _ => ack_to(&inbound, AckCode::Reject, Some("unsupported message type")),
    }
}

#[utoipa::path(
    post,
    path = "/api/hl7/v2/batch",
    tag = "Hl7",
    summary = "Batch",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn batch(
    State(state): State<AppState>,
    auth: Option<axum::Extension<RequestAuth>>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let parsed = match parse_batch(&body) {
        Ok(b) => b,
        Err(e) => return ar(&Inbound::unknown(), &e.to_string()),
    };
    let inbound = crate::hl7v2::BatchInbound::of(parsed.bhs.as_ref());
    let mut per_message: Vec<String> = Vec::with_capacity(parsed.messages.len());
    for inner in &parsed.messages {
        per_message.push(if may_send(auth.as_deref(), inner) {
            dispatch_inner_to_ack_body(&state, &headers, inner).await
        } else {
            let inbound = Inbound::of(inner);
            ack_to(
                &inbound,
                AckCode::Reject,
                Some("message not allowed for this caller"),
            )
        });
    }
    let envelope = encode_batch_ack(&inbound, &per_message);
    (StatusCode::OK, TEXT_PLAIN, envelope)
}
