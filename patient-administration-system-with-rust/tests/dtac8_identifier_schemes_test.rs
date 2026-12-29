//! DTAC-8, WPAS-11, QUAL-40: an identifier whose system has a scheme (here the NHS number, one scheme among any) is
//! checked before a patient body reaches person-service; an identifier of any other system is not.
//! Needs PostgreSQL: `cargo test -- --ignored`.

use crate::common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use patient_administration_system::{
    api::{fhir::fhir_router, rest},
    upstream::{StubPersonClient, StubWorkerClient},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

async fn request(app: &axum::Router, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let mime = if uri.starts_with("/fhir/") {
        "application/fhir+json"
    } else {
        "application/json"
    };
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", mime)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_endpoint_validates_and_the_patient_proxy_refuses_an_identifier_that_fails_its_scheme()
{
    let people = Arc::new(StubPersonClient::new());
    let s = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(people.clone());
    let app = rest::router(s);
    let call = async |method: &str, uri: &str, body: Value| request(&app, method, uri, body).await;
    let (st, v) = call(
        "POST",
        "/api/validate/identifier",
        json!({ "system": "https://fhir.nhs.uk/Id/nhs-number", "value": "943 476 5919" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        v["data"],
        json!({
            "system":"https://fhir.nhs.uk/Id/nhs-number", "value":"9434765919",
            "valid":true, "formatted":"943 476 5919"
        })
    );
    let (st, _) = call(
        "POST",
        "/api/validate/identifier",
        json!({ "system": "https://fhir.nhs.uk/Id/nhs-number", "value": "9434765918" }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // A system with no scheme is refused, not called valid.
    let (st, _) = call(
        "POST",
        "/api/validate/identifier",
        json!({ "system": "https://example.test/mrn", "value": "A-1" }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let bad = json!({ "name": { "family": "Lovelace" }, "identifiers": [{ "system": "https://fhir.nhs.uk/Id/nhs-number", "value": "9434765918" }] });
    let (st, v) = call("POST", "/api/patients", bad.clone()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("NHS number"));
    let (st, _) = call(
        "PUT",
        "/api/patients/00000000-0000-0000-0000-000000000001",
        bad,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for id in [
        json!({"type":SYSTEM,"value":"9434765918"}),
        json!({"identifier_type":"MRN","assigner":SYSTEM,"value":"9434765918"}),
        json!({"system":format!(" {SYSTEM} "),"value":"9434765918"}),
    ] {
        let (status, _) = call("POST", "/api/patients", json!({"identifiers":[id]})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert!(people.is_empty());
    let good = json!({ "name": { "family": "Lovelace" }, "identifiers": [{ "system": "https://fhir.nhs.uk/Id/nhs-number", "value": "9434765919" }] });
    let (st, v) = call("POST", "/api/patients", good).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // An identifier of a system with no scheme passes untouched.
    let other = json!({ "name": { "family": "Lovelace" }, "identifiers": [{ "system": "https://example.test/mrn", "value": "A-1" }] });
    let (st, _) = call("POST", "/api/patients", other).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn identity_proxy_errors_never_repeat_a_malformed_body() {
    let app = rest::router(
        common::build_state(&common::database_url().unwrap())
            .await
            .with_person_client(Arc::new(StubPersonClient::new()))
            .with_worker_client(Arc::new(StubWorkerClient::new())),
    );
    for collection in ["/api/patients", "/api/practitioners"] {
        let item = format!("{collection}/{}", Uuid::new_v4());
        for (method, uri) in [("POST", collection), ("PUT", item.as_str())] {
            let (status, problem) = request(&app, method, uri, json!(["private-identifier"])).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(
                !problem.to_string().contains("private-identifier"),
                "{method} {uri}"
            );
        }
    }
}

const SYSTEM: &str = "https://fhir.nhs.uk/Id/nhs-number";

fn patient() -> Value {
    json!({
        "resourceType":"Patient", "name":[{"family":"Jones","given":["Eleri"]}],
        "birthDate":"1980-01-15",
        "identifier":[{"system":SYSTEM,"value":"9434765919"}]
    })
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn fhir_patient_writes_check_every_declared_scheme_before_lookup_or_write() {
    let people = Arc::new(StubPersonClient::new());
    let app = fhir_router(
        common::build_state(&common::database_url().unwrap())
            .await
            .with_person_client(people.clone()),
    );
    let mut body = patient();
    let missing = format!("/fhir/Patient/{}", Uuid::new_v4());
    for invalid in [
        json!({"system":SYSTEM,"value":"9434765918"}),
        json!({"type":{"text":SYSTEM},"value":"9434765918"}),
        json!({"assigner":{"display":SYSTEM},"value":"9434765918"}),
    ] {
        body["identifier"] = json!([{"system":"urn:example:local","value":"9434765918"},invalid]);
        for (method, uri) in [("PUT", missing.as_str()), ("POST", "/fhir/Patient")] {
            let (status, problem) = request(&app, method, uri, body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {problem}");
            assert_eq!(problem["resourceType"], "OperationOutcome");
            assert_eq!(problem["issue"][0]["code"], "invalid");
            assert!(!problem.to_string().contains("9434765918"));
        }
    }
    assert!(people.is_empty());
    body["identifier"][1] = json!({"system":SYSTEM,"value":"943 476 5919"});
    let (status, made) = request(&app, "POST", "/fhir/Patient", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(made["identifier"], body["identifier"]);
    let item = format!("/fhir/Patient/{}", made["id"].as_str().unwrap());
    body["identifier"][1]["value"] = json!("9434765918");
    assert_eq!(
        request(&app, "PUT", &item, body).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(request(&app, "GET", &item, Value::Null).await.1, made);
}

async fn adt(app: &axum::Router, path: &str, message: String) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::post(path)
                .header("content-type", "application/hl7-v2")
                .body(Body::from(message))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_bare_hospital_number_cannot_identify_a_fhir_patient_by_digits_alone() {
    let people = Arc::new(StubPersonClient::new());
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(people.clone());
    let app = rest::router(state.clone());
    let (status, made) = request(&fhir_router(state), "POST", "/fhir/Patient", patient()).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let person_id = Uuid::parse_str(made["id"].as_str().unwrap()).unwrap();
    let send = async |identifier: &str, born: &str| {
        let message = format!(
            "MSH|^~\\&|FIXTURE|WARD|PAS|HOSP|20261229100000||ADT^A28|{}|P|2.5\rPID|1||{identifier}||Jones^Eleri||{born}|F\r",
            Uuid::new_v4().simple()
        );
        adt(&app, "/api/hl7/v2/patient", message).await
    };
    let invalid = send(&format!("9434765918^^^{SYSTEM}"), "19800115").await;
    assert!(
        invalid.contains("MSA|AE|") && !invalid.contains("9434765918"),
        "{invalid}"
    );
    let refused = send("9434765919", "").await;
    assert!(refused.contains("MSA|AE|"), "{refused}");
    assert!(!refused.contains("9434765919"));
    assert_eq!(people.len(), 1);
    let accepted = send("9434765919", "19800115").await;
    assert!(
        accepted.contains("MSA|AA|") && accepted.contains(&person_id.to_string()),
        "{accepted}"
    );
    assert_eq!(people.len(), 1);
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn a_refused_merge_must_not_create_a_survivor() {
    let people = Arc::new(StubPersonClient::new());
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_person_client(people.clone());
    let app = rest::router(state.clone());
    let (status, made) = request(&fhir_router(state), "POST", "/fhir/Patient", patient()).await;
    assert_eq!(status, StatusCode::OK);
    let merge = async |source: &str, born: &str| {
        let message = format!(
            "MSH|^~\\&|FIXTURE|WARD|PAS|HOSP|20261229110000||ADT^A40|{}|P|2.5\rPID|1||AB123456^^^LOCAL||Jones^Eleri||{born}|F\r{source}",
            Uuid::new_v4().simple()
        );
        adt(&app, "/api/hl7/v2/merge", message).await
    };
    for source in [
        "MRG|9434765919\r",
        "MRG|missing^^^LOCAL\r",
        "",
        "MRG|UNKNOWN\r",
    ] {
        let ack = merge(source, "").await;
        assert!(ack.contains("MSA|AE|"), "{ack}");
        assert_eq!(people.len(), 1, "refused merge created a new person");
    }
    let accepted = merge("MRG|9434765919\r", "19800115").await;
    assert!(
        accepted.contains("MSA|AA|") && accepted.contains(made["id"].as_str().unwrap()),
        "{accepted}"
    );
}
