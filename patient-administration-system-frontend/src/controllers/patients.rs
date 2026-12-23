//! Patients controller — list + detail pages.

use crate::services::person_api::PersonApiError;
use crate::tpl::json;
use crate::views::Views;
use axa::extract::Path;
use axa::prelude::*;
use axum::Extension;
use uuid::Uuid;

use crate::models::patient::{
    LISTED_PATIENTS, find_patient_by_id, list_active_patients, not_recorded,
};

pub fn routes() -> Routes {
    Routes::new()
        .prefix("/patients")
        .add("/", get(index))
        .add("/{id}", get(show))
}

/// `GET /patients` — list active patients.
pub async fn index(
    Extension(v): Extension<Views>,
    State(ctx): State<AppContext>,
) -> Result<Response> {
    let _ = &ctx;
    let patients = list_active_patients(LISTED_PATIENTS, "/patients").await;
    v.render(
        "patients/index.html",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "patients_unreachable": patients.is_none(),
            // RCA-DECL-1: a list that could not be read is shown as such, by `patients_unreachable`.
            "patients": patients.unwrap_or(Vec::new()),
            "patients_limit": LISTED_PATIENTS,
        }),
    )
}

/// `GET /patients/:id` — patient detail.
pub async fn show(
    Extension(v): Extension<Views>,
    State(ctx): State<AppContext>,
    Path(id): Path<Uuid>,
) -> Result<Response> {
    let _ = &ctx;
    let Some(p) = find_patient_by_id(id).await.map_err(|e| {
        tracing::warn!(error = %e, "the patient could not be read, or the read not recorded");
        match e {
            PersonApiError::NotRecorded(_) => not_recorded(),
            _ => Error::Message("Unable to load patient details right now.".to_string()),
        }
    })?
    else {
        return Err(Error::NotFound);
    };
    v.render(
        "patients/show.html",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "patient": p,
        }),
    )
}
