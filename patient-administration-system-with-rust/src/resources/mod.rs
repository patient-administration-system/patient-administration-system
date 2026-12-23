//! resources — Bed/Ward operations service

use crate::db::sql::{Pool, Transact};
use std::sync::Arc;
use uuid::Uuid;

use crate::db::repositories::{
    audit::{AuditLogRepository, UserContext},
    bed::BedRepository,
    outbox::OutboxRepository,
};
use crate::error::LogErr;
use crate::models::facility::{Bed, BedStatus};
use crate::streaming::{DomainEvent, EventPublisher};
use crate::{Error, Result};

pub use patient_administration_system_domain::resources::*;

pub struct ResourcesService {
    db: Pool,
    publisher: Arc<dyn EventPublisher>,
}

impl ResourcesService {
    pub fn new(db: Pool, publisher: Arc<dyn EventPublisher>) -> Self {
        Self { db, publisher }
    }

    /// Every bed of a ward, by room and bed name, with who is in it (WPAS-4, FR-218).
    pub async fn ward_overview(&self, ward_id: Uuid) -> Result<WardOverview> {
        use crate::db::row::RowExt;
        use crate::db::sql::{Conn, Stmt};
        let occupancy = self.ward_occupancy(ward_id).await?;
        let tz = crate::inbound::messages::timezone()?;
        let today = jiff::Timestamp::now().to_zoned_datetime(tz.clone()).date();
        let rows = self
            .db
            .all(Stmt::new(
                "SELECT b.id AS bed_id, b.name AS bed, r.name AS room, b.status, e.person_id, ba.encounter_id, \
                   a.id AS admission_id, ba.assigned_at, a.admitted_at \
                 FROM beds b JOIN rooms r ON r.id = b.room_id \
                 LEFT JOIN bed_assignments ba ON ba.bed_id = b.id AND ba.released_at IS NULL \
                 LEFT JOIN encounters e ON e.id = ba.encounter_id \
                 LEFT JOIN admissions a ON a.encounter_id = ba.encounter_id \
                 WHERE r.ward_id = $1 ORDER BY r.name, b.name, b.id",
                [ward_id.into()],
            ))
            .await?;
        let beds = rows
            .iter()
            .map(|r| {
                let admitted_at: Option<jiff::Timestamp> = r.col("admitted_at")?;
                Ok(BedLine {
                    bed_id: r.col("bed_id")?,
                    bed: r.col("bed")?,
                    room: r.col("room")?,
                    status: crate::db::repositories::bed::bed_status_from_str(
                        &r.col::<String>("status")?,
                    )?,
                    person_id: r.col("person_id")?,
                    encounter_id: r.col("encounter_id")?,
                    admission_id: r.col("admission_id")?,
                    in_bed_since: r.col("assigned_at")?,
                    admitted_at,
                    days_in_hospital: admitted_at.map(|t| {
                        crate::time::day_count(t.to_zoned_datetime(tz.clone()).date(), today).max(0)
                    }),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(WardOverview {
            ward_id,
            occupancy,
            beds,
        })
    }

    pub async fn ward_occupancy(&self, ward_id: Uuid) -> Result<WardOccupancy> {
        let beds = BedRepository::list_by_ward(&self.db, ward_id).await?;
        Ok(tally_occupancy(ward_id, &beds))
    }

    pub async fn set_bed_status(
        &self,
        bed_id: Uuid,
        new_status: BedStatus,
        ctx: &UserContext,
    ) -> Result<Bed> {
        self.set_bed_status_if_unchanged(bed_id, new_status, None, ctx)
            .await
    }

    /// [`Self::set_bed_status`] that refuses with `PreconditionFailed` when the bed has changed since the
    /// caller read it (OFH-10). The bed's row is locked first.
    ///
    /// While a patient is in the bed its state is not staff's to change, except to close it: that waits until the
    /// patient leaves (FR-266), and setting `occupied` again takes it back. Anything else is a conflict.
    pub async fn set_bed_status_if_unchanged(
        &self,
        bed_id: Uuid,
        new_status: BedStatus,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<Bed> {
        let ctx_clone = ctx.clone();
        let bed = self
            .db
            .in_txn::<_, Bed>(|txn| {
                Box::pin(async move {
                    BedRepository::select_for_update(txn, bed_id)
                        .await?
                        .ok_or_else(|| Error::not_found(format!("bed {bed_id}")))?;
                    if BedRepository::has_patient(txn, bed_id).await? {
                        return Self::change_occupied_bed(
                            txn, bed_id, new_status, expected, &ctx_clone,
                        )
                        .await;
                    }
                    let bed = BedRepository::update_status_if_current(
                        txn, bed_id, new_status, expected, true,
                    )
                    .await?;
                    AuditLogRepository::log(
                        txn,
                        "bed",
                        bed_id,
                        "set_status",
                        None,
                        Some(serde_json::json!({ "status": format!("{:?}", new_status) })),
                        &ctx_clone,
                    )
                    .await?;
                    publish_bed_status(txn, &bed).await?;
                    Ok(bed)
                })
            })
            .await?;
        self.publisher
            .publish(DomainEvent::new(
                "BedStatusChanged",
                serde_json::json!({ "bed_id": bed_id }),
            ))
            .await
            .log_warn("in-process event");
        Ok(bed)
    }
}

impl ResourcesService {
    /// Ask for an occupied bed to close when its patient leaves, or take that back. The bed is already locked.
    async fn change_occupied_bed(
        txn: &crate::db::sql::Txn,
        bed_id: Uuid,
        new_status: BedStatus,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<Bed> {
        let bed = BedRepository::find_by_id(txn, bed_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("bed {bed_id}")))?;
        if !crate::api::rest::concurrency::is_current(bed.updated_at, expected) {
            return Err(Error::precondition_failed(
                "the bed has changed since it was read; read it again",
            ));
        }
        let pending = match new_status {
            BedStatus::OutOfService => true,
            BedStatus::Occupied if bed.closure_pending => false,
            _ => {
                return Err(Error::conflict(
                    "a patient is in this bed; transfer or discharge them first",
                ));
            }
        };
        let bed = BedRepository::set_closure_pending(txn, bed_id, pending).await?;
        AuditLogRepository::log(
            txn,
            "bed",
            bed_id,
            "set_closure_pending",
            None,
            Some(serde_json::json!({ "closure_pending": pending })),
            ctx,
        )
        .await?;
        Ok(bed)
    }
}

/// Write the outbox events of a bed that has just taken its status: `BedStatusChanged`, and `BedRetired` when it is out
/// of service.
pub(crate) async fn publish_bed_status(txn: &crate::db::sql::Txn, bed: &Bed) -> Result<()> {
    OutboxRepository::publish(
        txn,
        "BedStatusChanged",
        &serde_json::json!({ "bed_id": bed.id, "status": format!("{:?}", bed.status) }),
    )
    .await?;
    if bed.status == BedStatus::OutOfService {
        OutboxRepository::publish(
            txn,
            "BedRetired",
            &serde_json::json!({ "bed_id": bed.id, "bed_code": bed.code }),
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_bed_status_is_not_set_when_the_database_is_gone() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let pub_: Arc<dyn EventPublisher> =
            Arc::new(crate::streaming::InMemoryEventPublisher::new());
        let svc = ResourcesService::new(pool, pub_);
        let err = svc
            .set_bed_status(Uuid::new_v4(), BedStatus::Cleaning, &UserContext::system())
            .await
            .expect_err("closed pool must fail");
        assert!(matches!(err, crate::Error::Database(_)));
    }
}
