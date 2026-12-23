//! FND-27 (FR-271): a name in an older character set is stored as it was written, or the message is refused; never damaged.
//! By HTTP and by MLLP. Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use patient_administration_system::api::rest::router;
use patient_administration_system::hl7v2::MllpServer;
use patient_administration_system::upstream::{PersonClient, StubPersonClient, UserContext};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;
use uuid::Uuid;

/// An ADT^A28 for a new patient called Siân, in ISO 8859-1, with `set` in MSH-18.
fn sian(mrn: &str, set: &str) -> Vec<u8> {
    let mut m = format!(
        "MSH|^~\\&|EMR|CLINIC|PAS|HOSP|20260105||ADT^A28|{}|P|2.5||||||{set}\rPID|1||{mrn}^^^HOSP^MR||Jones^Si",
        Uuid::new_v4().simple()
    )
    .into_bytes();
    m.extend_from_slice(b"\xe2n||19900115|F\r");
    m
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_name_in_an_older_character_set_is_stored_whole_or_the_message_is_refused() {
    let people = Arc::new(StubPersonClient::new());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(people.clone());
    let app = router(s);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = MllpServer::new(app.clone());
    tokio::spawn(async move { server.serve_listener(listener).await });

    let by_http = async |message: Vec<u8>| {
        let req = Request::post("/api/hl7/v2/patient")
            .header("content-type", "application/hl7-v2")
            .header("content-length", message.len())
            .body(Body::from(message))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec()
    };
    let by_mllp = async |message: Vec<u8>| {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let framed = [&[0x0b][..], &message, &[0x1c, 0x0d]].concat();
        s.write_all(&framed).await.unwrap();
        let mut out = Vec::new();
        while !out.contains(&0x1c) {
            assert_ne!(s.read_buf(&mut out).await.unwrap(), 0);
        }
        out
    };
    let ctx = UserContext {
        user_id: None,
        user_ip: None,
        user_agent: None,
    };
    for mllp in [false, true] {
        for (set, taken) in [("8859/1", true), ("", false), ("UNICODE UTF-8", false)] {
            let mrn = format!("M{}", Uuid::new_v4().simple());
            let message = sian(&mrn, set);
            let ack = if mllp {
                by_mllp(message).await
            } else {
                by_http(message).await
            };
            let ack = String::from_utf8(ack).unwrap();
            assert!(
                ack.contains(if taken { "MSA|AA" } else { "MSA|AE" }),
                "{set}: {ack}"
            );
            // The stand-in's search gives everyone it has.
            let mut found = people.search(&mrn, 20, &ctx).await.unwrap();
            found.retain(|p| {
                serde_json::Value::from(p.data.clone())
                    .to_string()
                    .contains(&mrn)
            });
            assert_eq!(found.len(), usize::from(taken), "{set}");
            if taken {
                assert_eq!(found[0].data["name"]["given"][0], "Siân");
            }
        }
    }
}
