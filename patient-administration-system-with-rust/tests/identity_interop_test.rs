//! FR-284, FR-285. Run the same PAS routes against the in-memory clients
//! and, when requested, disposable person-service and worker-service instances.
//! The live exercise creates, updates and deletes synthetic records.
use crate::common;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use patient_administration_system::{
    api::{fhir::fhir_router, rest},
    hl7v2::{SegmentRead, parse_message},
    upstream::{
        HttpPersonClient, HttpWorkerClient, PersonClient, StubPersonClient, StubWorkerClient,
        UserContext, WorkerClient,
    },
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tower::ServiceExt;
use uuid::Uuid;

fn workers() -> Arc<dyn WorkerClient> {
    match std::env::var("WORKER_SERVICE_LIVE_URL") {
        Ok(url) => Arc::new(HttpWorkerClient::new(url, Duration::from_secs(10), None).unwrap()),
        Err(_) => Arc::new(StubWorkerClient::new()),
    }
}

fn people() -> Arc<dyn PersonClient> {
    match std::env::var("PERSON_SERVICE_LIVE_URL") {
        Ok(url) => Arc::new(HttpPersonClient::new(url, Duration::from_secs(10), None).unwrap()),
        Err(_) => Arc::new(StubPersonClient::new()),
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn staff_messages_change_the_same_worker_and_remove_them() {
    let client = workers();
    let state = common::build_state(&common::database_url().unwrap())
        .await
        .with_worker_client(client.clone());
    let app = rest::router(state);
    let key = Uuid::new_v4().simple().to_string();
    let ctx = UserContext::default();
    let send = async |action: &str, family: &str| {
        let message = format!(
            "MSH|^~\\&|FIXTURE|WARDS|PAS|HOSP|20261228120000||MFN^M02|{}|P|2.5\rMFI|PRA|||UPD|AL\rMFE|{action}||20261228|{key}\rSTF|{key}||{family}^Gareth^Owen||M|19800101|A\r",
            Uuid::new_v4().simple()
        );
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/hl7/v2/mfn-staff")
                    .header("content-type", "application/hl7-v2")
                    .body(Body::from(message))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 65536).await.unwrap();
        let ack = parse_message(std::str::from_utf8(&body).unwrap()).unwrap();
        let msa = ack.segment("MSA").unwrap();
        assert_eq!(msa.raw(1), "AA", "{action}: {}", msa.raw(3));
    };
    send("MAD", "Jones").await;
    let hits = client.search(&key, 20, &ctx).await.unwrap();
    let added = hits
        .iter()
        .find(|w| w.data["identifiers"][0]["value"] == key)
        .unwrap();
    assert_eq!(added.data["name"]["family"], "Jones");
    assert_eq!(added.data["name"]["given"], json!(["Gareth", "Owen"]));
    send("MUP", "Evans").await;
    let updated = client.get(added.id, &ctx).await.unwrap();
    assert_eq!(updated.data["name"]["family"], "Evans");
    assert_eq!(updated.data["identifiers"][0]["value"], key);
    send("MDL", "Evans").await;
    assert!(matches!(
        client.get(added.id, &ctx).await,
        Err(patient_administration_system::Error::NotFound(_))
    ));
}

async fn request(app: &Router, method: Method, path: &str, body: &Value) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/fhir+json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    if status == StatusCode::NO_CONTENT {
        return Value::Null;
    }
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::OK, "{path}: {value}");
    value
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn fhir_people_round_trip_through_their_own_services() {
    let app = fhir_router(
        common::build_state(&common::database_url().unwrap())
            .await
            .with_person_client(people())
            .with_worker_client(workers()),
    );
    for kind in ["Patient", "Practitioner"] {
        let path = format!("/fhir/{kind}");
        let mut expected: Value =
            serde_json::from_str(include_str!("../examples/fhir-patient.json")).unwrap();
        expected["resourceType"] = json!(kind);
        let made = request(&app, Method::POST, &path, &expected).await;
        let id = Uuid::parse_str(made["id"].as_str().unwrap()).unwrap();
        assert_ne!(expected["id"], id.to_string());
        expected["id"] = json!(id);
        assert_eq!(made, expected);
        let item = format!("{path}/{id}");
        assert_eq!(
            request(&app, Method::GET, &item, &Value::Null).await,
            expected
        );
        expected["name"][0]["family"] = json!("Davies");
        expected["address"][0]["line"] = json!(["One", "Two"]);
        expected["address"][0]["use"] = json!("old");
        let mut update = expected.clone();
        update["id"] = json!("ignored-client-id");
        assert_eq!(request(&app, Method::PUT, &item, &update).await, expected);
        assert_eq!(
            request(&app, Method::GET, &item, &Value::Null).await,
            expected
        );
        if kind == "Patient" {
            let bundle = request(&app, Method::GET, &path, &Value::Null).await;
            assert_eq!(bundle["type"], "searchset");
            assert!(bundle.get("total").is_none());
            let first = request(&app, Method::GET, "/fhir/Patient?_count=1", &Value::Null).await;
            assert_eq!(first["entry"].as_array().unwrap().len(), 1);
            assert!(
                first["link"][0]["url"]
                    .as_str()
                    .unwrap()
                    .ends_with("/Patient?_count=1")
            );
            let entry = bundle["entry"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["resource"]["id"] == expected["id"])
                .unwrap();
            assert_eq!(entry["resource"], expected);
            assert_eq!(entry["search"]["mode"], "match");
            assert!(entry["fullUrl"].as_str().unwrap().ends_with(&item));
        }
        assert!(
            request(&app, Method::DELETE, &item, &Value::Null)
                .await
                .is_null()
        );
    }
}
