//! REST handlers for the resources surface: ward and bed reads, bed status changes and a bed listing on top
//! of [`crate::resources::ResourcesService`], and facility, ward and room creation and reads on top of the
//! facility repositories.

use crate::db::sql::Transact;
use axa::extract::{Json, Path};
use axum::{extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::Error;
use crate::api::rest::AppState;
use crate::api::rest::handlers::{HandlerResult, error_to_response};
use crate::api::rest::handlers::{audit_ctx, ok_json};
use crate::api::rest::upstream_proxy::user_context_from_headers;
use crate::db::repositories::audit::{AuditLogRepository, UserContext as RepoUserContext};
use crate::db::repositories::bed::BedRepository;
use crate::db::repositories::facility::{FacilityRepository, RoomRepository, WardRepository};
use crate::models::facility::{Bed, BedStatus, Facility, Room, Ward};

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct SetBedStatusBody {
    pub status: BedStatus,
}

/// `GET /api/wards/:id/occupancy` — counts of beds by status.
#[utoipa::path(
    get,
    path = "/api/wards/{id}/occupancy",
    tag = "Wards",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::resources::WardOccupancy>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn ward_occupancy(
    State(state): State<AppState>,
    Path(ward_id): Path<Uuid>,
) -> HandlerResult {
    match state.resources.ward_occupancy(ward_id).await {
        Ok(occ) => ok_json(occ),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/wards/{id}/overview`: every bed of the ward and who is in it, since when (WPAS-4, FR-218).
#[utoipa::path(
    get,
    path = "/api/wards/{id}/overview",
    tag = "Wards",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::resources::WardOverview>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn ward_overview(
    State(state): State<AppState>,
    Path(ward_id): Path<Uuid>,
) -> HandlerResult {
    match state.resources.ward_overview(ward_id).await {
        Ok(o) => ok_json(o),
        Err(e) => error_to_response(e),
    }
}

/// `PUT /api/beds/:id/status` — state-machine-checked bed status change.
/// Body: `{ "status": "Available" }`.
/// Needs `If-Match` with the bed's version, the `ETag` of `GET /api/beds/{id}`: none is `428`, a stale one `412` (OFH-10).
#[utoipa::path(
    put,
    path = "/api/beds/{id}/status",
    tag = "Beds",
    params(("id" = String, Path, description = "Path parameter `id`")),
    request_body = SetBedStatusBody,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::facility::Bed>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn set_bed_status(
    State(state): State<AppState>,
    Path(bed_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<SetBedStatusBody>,
) -> HandlerResult {
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let expected = match crate::api::rest::concurrency::require_if_match(&headers, "bed") {
        Ok(t) => t,
        Err(e) => return error_to_response(e),
    };
    match state
        .resources
        .set_bed_status_if_unchanged(bed_id, body.status, expected, &ctx)
        .await
    {
        Ok(bed) => ok_json(bed),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/wards/:id/beds` — list beds in the ward.
#[utoipa::path(
    get,
    path = "/api/wards/{id}/beds",
    tag = "Wards",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::facility::Bed>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_beds_by_ward(
    State(state): State<AppState>,
    Path(ward_id): Path<Uuid>,
) -> HandlerResult {
    match BedRepository::list_by_ward(&state.db, ward_id).await {
        Ok(beds) => ok_json(beds),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/beds/:id` — fetch a bed by id.
#[utoipa::path(
    get,
    path = "/api/beds/{id}",
    tag = "Beds",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::facility::Bed>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_bed(State(state): State<AppState>, Path(bed_id): Path<Uuid>) -> HandlerResult {
    match BedRepository::find_by_id(&state.db, bed_id).await {
        Ok(Some(bed)) => ok_json(bed),
        Ok(None) => error_to_response(Error::not_found(format!("bed {bed_id}"))),
        Err(e) => error_to_response(e),
    }
}

// ─── Facility / Ward / Room / Bed CRUD ─────────────────────────────────

/// The audit row of a create. It is written in the transaction of the create, so a failure here fails the
/// request and keeps nothing (NFR-25).
async fn write_audit_create<C: crate::db::sql::Conn>(
    db: &C,
    entity_type: &str,
    id: Uuid,
    payload: Value,
    ctx: &RepoUserContext,
) -> crate::Result<()> {
    AuditLogRepository::log(db, entity_type, id, "create", None, Some(payload), ctx).await
}

/// `POST /api/facilities` — create a facility from a `Facility` JSON body.
#[utoipa::path(
    post,
    path = "/api/facilities",
    tag = "Facilities",
    request_body = Facility,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::facility::Facility>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn create_facility(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut body): Json<Facility>,
) -> HandlerResult {
    if body.id == Uuid::nil() {
        body.id = Uuid::new_v4();
    }
    body.created_at = jiff::Timestamp::now();
    body.updated_at = body.created_at;
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let run = async {
        let txn = state.db.begin_txn().await?;
        let f = FacilityRepository::create(&txn, &body).await?;
        write_audit_create(
            &txn,
            "facility",
            f.id,
            patient_administration_system_domain::jsonx::snapshot(&f),
            &ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok::<_, Error>(f)
    };
    match run.await {
        Ok(f) => ok_json(f),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/facilities/:id`.
#[utoipa::path(
    get,
    path = "/api/facilities/{id}",
    tag = "Facilities",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::facility::Facility>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_facility(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match FacilityRepository::find_by_id(&state.db, id).await {
        Ok(Some(f)) => ok_json(f),
        Ok(None) => error_to_response(Error::not_found(format!("facility {id}"))),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/facilities` — list active facilities.
#[utoipa::path(
    get,
    path = "/api/facilities",
    tag = "Facilities",
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::facility::Facility>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_facilities(State(state): State<AppState>) -> HandlerResult {
    match FacilityRepository::list(&state.db).await {
        Ok(rows) => ok_json(rows),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/wards`.
#[utoipa::path(
    post,
    path = "/api/wards",
    tag = "Wards",
    request_body = Ward,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::facility::Ward>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn create_ward(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut body): Json<Ward>,
) -> HandlerResult {
    if body.id == Uuid::nil() {
        body.id = Uuid::new_v4();
    }
    body.created_at = jiff::Timestamp::now();
    body.updated_at = body.created_at;
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let run = async {
        let txn = state.db.begin_txn().await?;
        let w = WardRepository::create(&txn, &body).await?;
        write_audit_create(
            &txn,
            "ward",
            w.id,
            patient_administration_system_domain::jsonx::snapshot(&w),
            &ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok::<_, Error>(w)
    };
    match run.await {
        Ok(w) => ok_json(w),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/wards/:id`.
#[utoipa::path(
    get,
    path = "/api/wards/{id}",
    tag = "Wards",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::facility::Ward>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_ward(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match WardRepository::find_by_id(&state.db, id).await {
        Ok(Some(w)) => ok_json(w),
        Ok(None) => error_to_response(Error::not_found(format!("ward {id}"))),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/facilities/:id/wards`.
#[utoipa::path(
    get,
    path = "/api/facilities/{id}/wards",
    tag = "Facilities",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::facility::Ward>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_wards_by_facility(
    State(state): State<AppState>,
    Path(facility_id): Path<Uuid>,
) -> HandlerResult {
    match WardRepository::list_by_facility(&state.db, facility_id).await {
        Ok(rows) => ok_json(rows),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/rooms`.
#[utoipa::path(
    post,
    path = "/api/rooms",
    tag = "Rooms",
    request_body = Room,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::facility::Room>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn create_room(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut body): Json<Room>,
) -> HandlerResult {
    if body.id == Uuid::nil() {
        body.id = Uuid::new_v4();
    }
    body.created_at = jiff::Timestamp::now();
    body.updated_at = body.created_at;
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let run = async {
        let txn = state.db.begin_txn().await?;
        let r = RoomRepository::create(&txn, &body).await?;
        write_audit_create(
            &txn,
            "room",
            r.id,
            patient_administration_system_domain::jsonx::snapshot(&r),
            &ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok::<_, Error>(r)
    };
    match run.await {
        Ok(r) => ok_json(r),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/rooms/:id`.
#[utoipa::path(
    get,
    path = "/api/rooms/{id}",
    tag = "Rooms",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::facility::Room>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn get_room(State(state): State<AppState>, Path(id): Path<Uuid>) -> HandlerResult {
    match RoomRepository::find_by_id(&state.db, id).await {
        Ok(Some(r)) => ok_json(r),
        Ok(None) => error_to_response(Error::not_found(format!("room {id}"))),
        Err(e) => error_to_response(e),
    }
}

/// `GET /api/wards/:id/rooms`.
#[utoipa::path(
    get,
    path = "/api/wards/{id}/rooms",
    tag = "Wards",
    params(("id" = String, Path, description = "Path parameter `id`")),
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<Vec<crate::models::facility::Room>>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn list_rooms_by_ward(
    State(state): State<AppState>,
    Path(ward_id): Path<Uuid>,
) -> HandlerResult {
    match RoomRepository::list_by_ward(&state.db, ward_id).await {
        Ok(rows) => ok_json(rows),
        Err(e) => error_to_response(e),
    }
}

/// `POST /api/beds`.
#[utoipa::path(
    post,
    path = "/api/beds",
    tag = "Beds",
    request_body = Bed,
    responses(
        (status = 200, description = "Success; the `ApiResponse` envelope", body = crate::api::ApiResponse<crate::models::facility::Bed>),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn create_bed(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut body): Json<Bed>,
) -> HandlerResult {
    if body.id == Uuid::nil() {
        body.id = Uuid::new_v4();
    }
    body.created_at = jiff::Timestamp::now();
    body.updated_at = body.created_at;
    let ctx = audit_ctx(&user_context_from_headers(&headers));
    let run = async {
        let txn = state.db.begin_txn().await?;
        let b = BedRepository::create(&txn, &body).await?;
        write_audit_create(
            &txn,
            "bed",
            b.id,
            patient_administration_system_domain::jsonx::snapshot(&b),
            &ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok::<_, Error>(b)
    };
    match run.await {
        Ok(b) => ok_json(b),
        Err(e) => error_to_response(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use std::sync::Arc;

    #[tokio::test]
    async fn resource_handlers_return_error_responses_when_pool_is_closed() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let state = AppState::new(
            pool,
            Arc::new(crate::streaming::InMemoryEventPublisher::new()),
        );
        let headers = HeaderMap::new();
        let id = Uuid::new_v4();

        assert_ne!(
            ward_occupancy(State(state.clone()), Path(id))
                .await
                .status(),
            StatusCode::OK
        );
        assert_ne!(
            ward_overview(State(state.clone()), Path(id)).await.status(),
            StatusCode::OK
        );
        assert_ne!(
            list_beds_by_ward(State(state.clone()), Path(id))
                .await
                .status(),
            StatusCode::OK
        );
        assert_ne!(
            get_bed(State(state.clone()), Path(id)).await.status(),
            StatusCode::OK
        );
        assert_ne!(
            get_facility(State(state.clone()), Path(id)).await.status(),
            StatusCode::OK
        );
        assert_ne!(
            list_facilities(State(state.clone())).await.status(),
            StatusCode::OK
        );
        assert_ne!(
            get_ward(State(state.clone()), Path(id)).await.status(),
            StatusCode::OK
        );
        assert_ne!(
            list_wards_by_facility(State(state.clone()), Path(id))
                .await
                .status(),
            StatusCode::OK
        );
        assert_ne!(
            get_room(State(state.clone()), Path(id)).await.status(),
            StatusCode::OK
        );
        assert_ne!(
            list_rooms_by_ward(State(state.clone()), Path(id))
                .await
                .status(),
            StatusCode::OK
        );

        let mut f = Facility::new(
            "Main".into(),
            "M1".into(),
            crate::models::Address::default(),
        );
        f.id = Uuid::nil();
        assert_ne!(
            create_facility(State(state.clone()), headers.clone(), Json(f))
                .await
                .status(),
            StatusCode::OK
        );

        let mut w = Ward::new(id, "Ward A".into(), "WA".into(), 10);
        w.id = Uuid::nil();
        assert_ne!(
            create_ward(State(state.clone()), headers.clone(), Json(w))
                .await
                .status(),
            StatusCode::OK
        );

        let mut r = Room::new(id, "Room 1".into(), "R1".into());
        r.id = Uuid::nil();
        assert_ne!(
            create_room(State(state.clone()), headers.clone(), Json(r))
                .await
                .status(),
            StatusCode::OK
        );

        let mut b = Bed::new(id, "Bed 1".into(), "B1".into());
        b.id = Uuid::nil();
        assert_ne!(
            create_bed(State(state), headers, Json(b)).await.status(),
            StatusCode::OK
        );
    }
}
