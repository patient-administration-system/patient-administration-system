//! Part of [`super`]: people.

use super::*;
use crate::api::fhir::r5;

#[utoipa::path(
    get,
    path = "/fhir/Patient/{id}",
    tag = "FHIR",
    summary = "Get patient",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "FHIR R5 Patient"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server or upstream error; an OperationOutcome"),
    )
)]
pub async fn get_patient(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> FhirResult {
    let client = need_person_client(&state).map_err(error_to_response)?;
    let ctx = user_context_from_headers(&headers);
    let person = client.get(id, &ctx).await.map_err(error_to_response)?;
    Ok(Json(r5::person("Patient", person.id, &person.data)))
}

#[utoipa::path(
    post,
    path = "/fhir/Patient",
    tag = "FHIR",
    summary = "Create patient",
    responses(
        (status = 200, description = "FHIR R5 Patient"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server or upstream error; an OperationOutcome"),
    )
)]
pub async fn create_patient(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> FhirResult {
    let client = need_person_client(&state).map_err(error_to_response)?;
    let ctx = user_context_from_headers(&headers);
    let fields = identity::decode("Patient", body).map_err(error_to_response)?;
    let person = client
        .create(PersonCreate { fields }, &ctx)
        .await
        .map_err(error_to_response)?;
    Ok(Json(r5::person("Patient", person.id, &person.data)))
}

#[utoipa::path(
    put,
    path = "/fhir/Patient/{id}",
    tag = "FHIR",
    summary = "Update patient",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "FHIR R5 Patient"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server or upstream error; an OperationOutcome"),
    )
)]
pub async fn update_patient(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> FhirResult {
    let client = need_person_client(&state).map_err(error_to_response)?;
    let ctx = user_context_from_headers(&headers);
    let fields = identity::decode("Patient", body).map_err(error_to_response)?;
    let current = client.get(id, &ctx).await.map_err(error_to_response)?;
    let fields = identity::update(current.data, fields);
    let person = client
        .update(id, PersonCreate { fields }, &ctx)
        .await
        .map_err(error_to_response)?;
    Ok(Json(r5::person("Patient", person.id, &person.data)))
}

#[utoipa::path(
    delete,
    path = "/fhir/Patient/{id}",
    tag = "FHIR",
    summary = "Delete patient",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 204, description = "Deleted"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server or upstream error; an OperationOutcome"),
    )
)]
pub async fn delete_patient(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, (StatusCode, Json<OperationOutcome>)> {
    let client = need_person_client(&state).map_err(error_to_response)?;
    let ctx = user_context_from_headers(&headers);
    AdmissionRepository::refuse_if_open(&state.db, id)
        .await
        .map_err(error_to_response)?;
    client.delete(id, &ctx).await.map_err(error_to_response)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/fhir/Patient",
    tag = "FHIR",
    summary = "List patients as a FHIR R5 searchset",
    params(("_count" = Option<u32>, Query, minimum = 1, maximum = 500, description = "Maximum patients, 1 to 500 (default 20)")),
    responses(
        (status = 200, description = "FHIR R5 searchset Bundle of Patient resources"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server or upstream error; an OperationOutcome"),
    )
)]
pub async fn list_patients(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(pairs): axum::extract::Query<Vec<(String, String)>>,
) -> FhirResult {
    let client = need_person_client(&state).map_err(error_to_response)?;
    let ctx = user_context_from_headers(&headers);
    let count = match pairs.as_slice() {
        [] => Some(20),
        [(key, value)] if key == "_count" => {
            value.parse::<u32>().ok().filter(|v| (1..=500).contains(v))
        }
        _ => None,
    }
    .ok_or_else(|| {
        error_to_response(Error::validation(
            "Patient search takes only _count from 1 to 500",
        ))
    })?;
    let persons = client
        .search("", count, &ctx)
        .await
        .map_err(error_to_response)?;
    let resources = persons
        .into_iter()
        .map(|p| r5::person("Patient", p.id, &p.data))
        .collect();
    let path = if pairs.is_empty() {
        "/Patient".to_string()
    } else {
        format!("/Patient?_count={count}")
    };
    let mut bundle = r5::searchset(&r5::base_url(&headers), &path, resources);
    // The service returns a limited list without a reliable population count.
    if let Some(fields) = bundle.as_object_mut() {
        fields.remove("total");
    }
    Ok(Json(bundle))
}

#[utoipa::path(
    get,
    path = "/fhir/Practitioner/{id}",
    tag = "FHIR",
    summary = "Get practitioner",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "FHIR R5 Practitioner"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server or upstream error; an OperationOutcome"),
    )
)]
pub async fn get_practitioner(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> FhirResult {
    let client = need_worker_client(&state).map_err(error_to_response)?;
    let ctx = user_context_from_headers(&headers);
    let worker = client.get(id, &ctx).await.map_err(error_to_response)?;
    Ok(Json(r5::person("Practitioner", worker.id, &worker.data)))
}

#[utoipa::path(
    post,
    path = "/fhir/Practitioner",
    tag = "FHIR",
    summary = "Create practitioner",
    responses(
        (status = 200, description = "FHIR R5 Practitioner"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server or upstream error; an OperationOutcome"),
    )
)]
pub async fn create_practitioner(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> FhirResult {
    let client = need_worker_client(&state).map_err(error_to_response)?;
    let ctx = user_context_from_headers(&headers);
    let fields = identity::decode("Practitioner", body).map_err(error_to_response)?;
    let worker = client
        .create(WorkerCreate { fields }, &ctx)
        .await
        .map_err(error_to_response)?;
    Ok(Json(r5::person("Practitioner", worker.id, &worker.data)))
}

#[utoipa::path(
    put,
    path = "/fhir/Practitioner/{id}",
    tag = "FHIR",
    summary = "Update practitioner",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "FHIR R5 Practitioner"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server or upstream error; an OperationOutcome"),
    )
)]
pub async fn update_practitioner(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> FhirResult {
    let client = need_worker_client(&state).map_err(error_to_response)?;
    let ctx = user_context_from_headers(&headers);
    let fields = identity::decode("Practitioner", body).map_err(error_to_response)?;
    let current = client.get(id, &ctx).await.map_err(error_to_response)?;
    let fields = identity::update(current.data, fields);
    let worker = client
        .update(id, WorkerCreate { fields }, &ctx)
        .await
        .map_err(error_to_response)?;
    Ok(Json(r5::person("Practitioner", worker.id, &worker.data)))
}

#[utoipa::path(
    delete,
    path = "/fhir/Practitioner/{id}",
    tag = "FHIR",
    summary = "Delete practitioner",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 204, description = "Deleted"),
        (status = "4XX", description = "Error; an OperationOutcome"),
        (status = "5XX", description = "Server or upstream error; an OperationOutcome"),
    )
)]
pub async fn delete_practitioner(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, (StatusCode, Json<OperationOutcome>)> {
    let client = need_worker_client(&state).map_err(error_to_response)?;
    let ctx = user_context_from_headers(&headers);
    client.delete(id, &ctx).await.map_err(error_to_response)?;
    Ok(StatusCode::NO_CONTENT)
}
