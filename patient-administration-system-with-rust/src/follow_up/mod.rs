//! Human follow-up after a missed appointment (CAP-7).
//!
//! A clinician lists the services whose misses must always get a person's attention
//! (`follow_up_policies`, with `approved_by`). Marking an appointment on such a service as a no-show
//! creates one `follow_up_tasks` row, due within `PAS_FOLLOW_UP_HOURS` (default 48), in the same
//! transaction. The task is closed only by a person recording an outcome and their name.
//!
//! The rule this module exists to keep: **a miss triggers contact, never discharge.** Nothing here removes
//! the patient from a waiting list, discharges them, or stops their referral-to-treatment clock; the
//! no-show path returns the waiting-list entry to `waiting`, as it always has.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::config::env;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::repositories::outbox::OutboxRepository;
use crate::models::appointment::Appointment;
use crate::{Error, Result};

crate::string_enum! {
    /// What happened on a follow-up call.
    pub enum TaskOutcome {
        ReachedRebooked = "reached_rebooked",
        ReachedWillAttend = "reached_will_attend",
        ReachedNoLongerNeeded = "reached_no_longer_needed",
        NoAnswer = "no_answer",
        WrongNumber = "wrong_number",
        DeclinedHelp = "declined_help",
        ClinicalEscalation = "clinical_escalation",
    }
}

fn due_after() -> Result<SignedDuration> {
    Ok(SignedDuration::from_hours(env::int("PAS_FOLLOW_UP_HOURS")?))
}

/// Ask a person to phone about an appointment. While a call for the same reason is waiting this changes nothing; once that
/// one is closed, a new request is a new call (FR-58, FR-214).
pub(crate) async fn ask_for_call<C: Conn>(
    conn: &C,
    appointment_id: Uuid,
    person_id: Uuid,
    reason: crate::communication::ladder::CallReason,
    due: Timestamp,
) -> Result<()> {
    conn.run(Stmt::new(
        "INSERT INTO staff_call_tasks (id, appointment_id, person_id, reason, due_at) VALUES ($1,$2,$3,$4,$5) \
         ON CONFLICT (appointment_id, reason) WHERE handled_at IS NULL DO NOTHING",
        [
            Uuid::new_v4().into(),
            appointment_id.into(),
            person_id.into(),
            reason.as_str().into(),
            due.into(),
        ],
    ))
    .await?;
    Ok(())
}

/// What a task says when nobody told us the service.
pub(crate) const SERVICE_UNKNOWN: &str = "unknown";

/// Keep the service of an appointment that has no slot to say it: a visit in a series, or a booking by HL7 v2 (FR-71).
pub(crate) async fn set_service<C: Conn>(
    conn: &C,
    appointment_id: Uuid,
    service_type: Option<&str>,
) -> Result<()> {
    let Some(service) = service_type.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    conn.run(Stmt::new(
        "UPDATE appointments SET service_type = $2 WHERE id = $1",
        [appointment_id.into(), service.into()],
    ))
    .await?;
    Ok(())
}

/// The appointment's service when a person must follow up a miss, or phone before a patient's own cancel is applied:
/// one a clinician has listed, or [`SERVICE_UNKNOWN`] when it is not known, because it might be. The service is the
/// clinic's, or for an appointment with no slot the one kept with it. Where no service is listed there is nothing an
/// unknown one could be, so nobody is asked.
pub(crate) async fn needs_a_person<C: Conn>(
    conn: &C,
    appointment_id: Uuid,
) -> Result<Option<String>> {
    let Some(row) = conn
        .one(Stmt::new(
            "SELECT x.service, EXISTS (SELECT 1 FROM follow_up_policies p WHERE p.service_type = x.service) AS listed, \
               EXISTS (SELECT 1 FROM follow_up_policies) AS any_listed \
             FROM (SELECT NULLIF(btrim(COALESCE(sc.service_type, a.service_type)), '') AS service \
                     FROM appointments a LEFT JOIN slots sl ON sl.id = a.slot_id \
                     LEFT JOIN schedules sc ON sc.id = sl.schedule_id WHERE a.id = $1) x",
            [appointment_id.into()],
        ))
        .await?
    else {
        return Ok(None);
    };
    Ok(match row.col::<Option<String>>("service")? {
        Some(service) => row.col::<bool>("listed")?.then_some(service),
        None => row
            .col::<bool>("any_listed")?
            .then(|| SERVICE_UNKNOWN.to_string()),
    })
}

/// Called inside the no-show transaction. Creates the task when the appointment's service is listed, or is not known; a
/// second call for the same appointment does nothing.
pub(crate) async fn on_no_show<C: Conn>(
    conn: &C,
    appt: &Appointment,
    ctx: &UserContext,
) -> Result<()> {
    let Some(service) = needs_a_person(conn, appt.id).await? else {
        return Ok(());
    };
    let id = Uuid::new_v4();
    let due = crate::time::plus(Timestamp::now(), due_after()?)?;
    let made = conn
        .run(Stmt::new(
            "INSERT INTO follow_up_tasks (id, appointment_id, person_id, service_type, due_at) \
             VALUES ($1,$2,$3,$4,$5) ON CONFLICT (appointment_id) DO NOTHING",
            [
                id.into(),
                appt.id.into(),
                appt.person_id.into(),
                service.clone().into(),
                due.into(),
            ],
        ))
        .await?;
    if made.rows_affected() == 0 {
        return Ok(());
    }
    AuditLogRepository::log(
        conn,
        "appointment",
        appt.id,
        "follow_up_task_created",
        None,
        Some(serde_json::json!({ "task_id": id, "service_type": service, "due_at": due })),
        ctx,
    )
    .await?;
    OutboxRepository::publish(
        conn,
        "FollowUpTaskCreated",
        &serde_json::json!({ "task_id": id, "appointment_id": appt.id, "due_at": due }),
    )
    .await?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Policy {
    pub service_type: String,
    pub approved_by: String,
    pub approved_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Task {
    pub id: Uuid,
    pub appointment_id: Uuid,
    pub person_id: Uuid,
    pub service_type: String,
    pub due_at: Timestamp,
    pub overdue: bool,
    pub appointment_start: Timestamp,
}

pub struct FollowUpService {
    db: Pool,
}

impl FollowUpService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }

    /// List a service. `approved_by` must name a person.
    pub async fn approve_policy(
        &self,
        service_type: &str,
        approved_by: &str,
        ctx: &UserContext,
    ) -> Result<Policy> {
        let service_type = service_type.trim();
        let approved_by = approved_by.trim();
        if service_type.is_empty() || service_type.chars().count() > 200 {
            return Err(Error::validation(
                "service_type must be 1 to 200 characters",
            ));
        }
        let approved_by = crate::validation::named_person(
            approved_by,
            "a follow-up policy needs a named clinician's approval (approved_by)",
        )?;
        let txn = self.db.begin_txn().await?;
        txn.run(Stmt::new(
            "INSERT INTO follow_up_policies (service_type, approved_by) VALUES ($1,$2) \
                 ON CONFLICT (service_type) DO UPDATE SET approved_by = $2, approved_at = now()",
            [service_type.into(), approved_by.into()],
        ))
        .await?;
        AuditLogRepository::log(
            &txn,
            "follow_up_policy",
            Uuid::new_v5(&Uuid::NAMESPACE_OID, service_type.as_bytes()),
            "approved",
            None,
            Some(serde_json::json!({ "service_type": service_type, "approved_by": approved_by })),
            ctx,
        )
        .await?;
        txn.commit().await?;
        self.policies()
            .await?
            .into_iter()
            .find(|p| p.service_type == service_type)
            .ok_or_else(|| Error::internal("approved policy not found"))
    }

    pub async fn policies(&self) -> Result<Vec<Policy>> {
        let rows = self
            .db
            .all(Stmt::text("SELECT service_type, approved_by, approved_at FROM follow_up_policies ORDER BY service_type",
            ))
.await?;
        rows.iter()
            .map(|r| {
                Ok(Policy {
                    service_type: r.col("service_type")?,
                    approved_by: r.col("approved_by")?,
                    approved_at: r.col("approved_at")?,
                })
            })
            .collect()
    }

    /// Open tasks, most overdue first.
    pub async fn open_tasks(&self, rows: impl Into<crate::paging::Rows>) -> Result<Vec<Task>> {
        let rows = rows.into();
        let rows = self
            .db
            .all(Stmt::new("SELECT t.id, t.appointment_id, t.person_id, t.service_type, t.due_at, a.start_datetime \
                 FROM follow_up_tasks t JOIN appointments a ON a.id = t.appointment_id \
                 WHERE t.closed_at IS NULL ORDER BY t.due_at, t.id LIMIT $1 OFFSET $2",
                [rows.fetch()?.into(), rows.offset()?.into()],
            ))
.await?;
        let now = Timestamp::now();
        rows.iter()
            .map(|r| {
                let due_at: Timestamp = r.col("due_at")?;
                Ok(Task {
                    id: r.col("id")?,
                    appointment_id: r.col("appointment_id")?,
                    person_id: r.col("person_id")?,
                    service_type: r.col("service_type")?,
                    due_at,
                    overdue: due_at < now,
                    appointment_start: r.col("start_datetime")?,
                })
            })
            .collect()
    }

    /// A person records what happened. Refused without a valid outcome and a name, and for a task that is
    /// not open. Closing is the only way a task ends.
    pub async fn close_task(
        &self,
        id: Uuid,
        outcome: &str,
        closed_by: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        let outcome: TaskOutcome = outcome.parse().map_err(|_| {
            Error::validation(format!(
                "outcome must be one of {}",
                TaskOutcome::NAMES.join(", ")
            ))
        })?;
        let closed_by = crate::validation::named_person(
            closed_by,
            "a follow-up is closed by a named person (closed_by)",
        )?;
        let txn = self.db.begin_txn().await?;
        let row = txn
            .one(Stmt::new(
                "UPDATE follow_up_tasks SET outcome = $2, closed_by = $3, closed_at = now() \
                 WHERE id = $1 AND closed_at IS NULL RETURNING appointment_id",
                [id.into(), outcome.as_str().into(), closed_by.into()],
            ))
            .await?;
        let Some(row) = row else {
            return Err(Error::conflict("that follow-up task is not open"));
        };
        let appointment_id: Uuid = row.col("appointment_id")?;
        AuditLogRepository::log(
            &txn,
            "appointment",
            appointment_id,
            "follow_up_task_closed",
            None,
            Some(serde_json::json!({ "task_id": id, "outcome": outcome.as_str(), "closed_by": closed_by })),
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn approve_policy_rejects_blank_service_type_before_db() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = FollowUpService::new(pool);
        let err = svc
            .approve_policy("   ", "Dr A", &UserContext::system())
            .await
            .expect_err("blank service_type must fail");
        assert!(matches!(err, Error::Validation(_)));
    }
}
