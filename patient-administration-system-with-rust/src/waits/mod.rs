//! Wait-time and lead-time data (CAP-8).
//!
//! - **Lead time** of an appointment is the time from when it was booked to when it starts. It is computed
//!   from the booking time, never stored, so it cannot drift.
//! - **Weeks waited** on a pathway is the referral-to-treatment clock's own figure (`compute_active_weeks`).
//! - **Long waiters** are active pathways over N weeks (`PAS_CHECK_WEEKS`, default 26) with no
//!   "do you still need this?" check in the last D days (`PAS_CHECK_REPEAT_DAYS`, default 90).
//! - **The answer** is recorded and audited by a named person. Answering "no longer needed" changes nothing
//!   else: it does not remove the patient from a list or stop their clock. A person decides what follows.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact, Txn};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::env;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::repositories::rtt::RttRepository;
use crate::models::rtt::compute_active_weeks;
use crate::{Error, Result};

pub const ANSWERS: [&str; 4] = ["still_needed", "no_longer_needed", "unsure", "no_reply"];

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LeadTime {
    pub appointment_id: Uuid,
    pub booked_at: Timestamp,
    pub starts_at: Timestamp,
    /// Whole days from booking to the visit (negative never: an appointment starts after it is made).
    pub lead_days: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PathwayWait {
    pub pathway_id: Uuid,
    pub target_service: String,
    pub weeks_waited: u32,
    #[schema(required = true)]
    pub last_check_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PatientWaits {
    pub person_id: Uuid,
    pub appointments: Vec<LeadTime>,
    pub pathways: Vec<PathwayWait>,
}

pub struct WaitsService {
    db: Pool,
}

impl WaitsService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }

    fn lead(appointment_id: Uuid, booked_at: Timestamp, starts_at: Timestamp) -> LeadTime {
        LeadTime {
            appointment_id,
            booked_at,
            starts_at,
            lead_days: crate::time::whole_days(starts_at.duration_since(booked_at)).max(0),
        }
    }

    pub async fn lead_time(&self, appointment_id: Uuid) -> Result<LeadTime> {
        let r = self
            .db
            .one(Stmt::new("SELECT created_at, start_datetime FROM appointments WHERE id = $1 AND deleted_at IS NULL",
                [appointment_id.into()],
            ))
.await?
            .ok_or_else(|| Error::not_found(format!("appointment {appointment_id}")))?;
        Ok(Self::lead(
            appointment_id,
            r.col("created_at")?,
            r.col("start_datetime")?,
        ))
    }

    async fn weeks(&self, pathway_id: Uuid) -> Result<u32> {
        let events = RttRepository::list_events_for_pathway(&self.db, pathway_id).await?;
        Ok(compute_active_weeks(&events, Timestamp::now()))
    }

    /// A patient's appointments (lead time of each, not cancelled) and pathways (weeks waited).
    pub async fn patient_waits(&self, person_id: Uuid) -> Result<PatientWaits> {
        let appts = self
            .db
            .all(Stmt::new("SELECT id, created_at, start_datetime FROM appointments \
                 WHERE person_id = $1 AND deleted_at IS NULL AND status NOT IN ('cancelled','no_show') \
                 ORDER BY start_datetime",
                [person_id.into()],
            ))
.await?;
        let appointments = appts
            .iter()
            .map(|r| {
                Ok(Self::lead(
                    r.col("id")?,
                    r.col("created_at")?,
                    r.col("start_datetime")?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let paths = self
            .db
            .all(Stmt::new("SELECT p.id, p.target_service, \
                        (SELECT max(asked_at) FROM still_needed_checks c WHERE c.pathway_id = p.id) AS last_check \
                 FROM rtt_pathways p WHERE p.person_id = $1 AND p.stopped_at IS NULL ORDER BY p.started_at",
                [person_id.into()],
            ))
.await?;
        let mut pathways = Vec::new();
        for r in &paths {
            let id: Uuid = r.col("id")?;
            pathways.push(PathwayWait {
                pathway_id: id,
                target_service: r.col("target_service")?,
                weeks_waited: self.weeks(id).await?,
                last_check_at: r.col("last_check")?,
            });
        }
        Ok(PatientWaits {
            person_id,
            appointments,
            pathways,
        })
    }

    /// One window of the open pathways with no check asked in the last `repeat_days`, earliest clock start first
    /// (ties by id), each with the weeks it has waited. The due-check route keeps those over its threshold and
    /// reads on until its page is full ([`crate::paging::Page::fill`]), so it never holds every pathway at once.
    pub async fn unchecked_window(
        &self,
        repeat_days: Option<i64>,
        rows: crate::paging::Rows,
    ) -> Result<Vec<(Uuid, PathwayWait)>> {
        let repeat = match repeat_days {
            Some(d) => d,
            None => env::int("PAS_CHECK_REPEAT_DAYS")?,
        };
        let found = self
            .db
            .all(Stmt::new("SELECT p.id, p.person_id, p.target_service, \
                        (SELECT max(asked_at) FROM still_needed_checks c WHERE c.pathway_id = p.id) AS last_check \
                 FROM rtt_pathways p WHERE p.stopped_at IS NULL \
                   AND NOT EXISTS (SELECT 1 FROM still_needed_checks c WHERE c.pathway_id = p.id \
                                   AND c.asked_at > now() - make_interval(days => $1::int)) \
                 ORDER BY p.started_at, p.id LIMIT $2 OFFSET $3",
                [
                    crate::arith::narrow::<i32, _>("repeat days", repeat)?.into(),
                    rows.limit()?.into(),
                    rows.offset()?.into(),
                ],
            ))
            .await?;
        let ids = found
            .iter()
            .map(|r| r.col("id"))
            .collect::<Result<Vec<Uuid>>>()?;
        let events = RttRepository::events_for_pathways(&self.db, &ids).await?;
        let now = Timestamp::now();
        found
            .iter()
            .zip(ids)
            .map(|(r, id)| {
                Ok((
                    r.col("person_id")?,
                    PathwayWait {
                        pathway_id: id,
                        target_service: r.col("target_service")?,
                        weeks_waited: compute_active_weeks(
                            events.get(&id).map_or(&[][..], Vec::as_slice),
                            now,
                        ),
                        last_check_at: r.col("last_check")?,
                    },
                ))
            })
            .collect()
    }

    /// The weeks a due check needs: the request's, or `PAS_CHECK_WEEKS`.
    pub fn check_weeks(weeks: Option<i64>) -> Result<i64> {
        match weeks {
            Some(w) => Ok(w),
            None => Ok(env::int("PAS_CHECK_WEEKS")?),
        }
    }

    /// Active pathways over `weeks` waited with no check asked in the last `repeat_days`, most weeks waited first,
    /// for a validation campaign. All of
    /// them, not the oldest few thousand: a campaign filters this by service, so a cut here would empty a
    /// newer service's cohort. The route pages what it shows.
    pub async fn due_for_check(
        &self,
        weeks: Option<i64>,
        repeat_days: Option<i64>,
    ) -> Result<Vec<(Uuid, PathwayWait)>> {
        let weeks = match weeks {
            Some(w) => w,
            None => env::int("PAS_CHECK_WEEKS")?,
        };
        let repeat = match repeat_days {
            Some(d) => d,
            None => env::int("PAS_CHECK_REPEAT_DAYS")?,
        };
        let rows = self
            .db
            .all(Stmt::new("SELECT p.id, p.person_id, p.target_service, \
                        (SELECT max(asked_at) FROM still_needed_checks c WHERE c.pathway_id = p.id) AS last_check \
                 FROM rtt_pathways p WHERE p.stopped_at IS NULL \
                   AND NOT EXISTS (SELECT 1 FROM still_needed_checks c WHERE c.pathway_id = p.id \
                                   AND c.asked_at > now() - make_interval(days => $1::int)) \
                 ORDER BY p.started_at",
                [crate::arith::narrow::<i32, _>("repeat days", repeat)?.into()],
            ))
.await?;
        let ids = rows
            .iter()
            .map(|r| r.col("id"))
            .collect::<Result<Vec<Uuid>>>()?;
        let events = RttRepository::events_for_pathways(&self.db, &ids).await?;
        let now = Timestamp::now();
        let mut out = Vec::new();
        for (r, id) in rows.iter().zip(ids) {
            let w = compute_active_weeks(events.get(&id).map_or(&[][..], Vec::as_slice), now);
            if i64::from(w) >= weeks {
                out.push((
                    r.col("person_id")?,
                    PathwayWait {
                        pathway_id: id,
                        target_service: r.col("target_service")?,
                        weeks_waited: w,
                        last_check_at: r.col("last_check")?,
                    },
                ));
            }
        }
        // Longest first, then by pathway, so that a page of this list starts where the last one stopped.
        out.sort_by_key(|(_, p)| (std::cmp::Reverse(p.weeks_waited), p.pathway_id));
        Ok(out)
    }

    /// A person asks a patient whether they still need this. Returns the check's id.
    pub async fn ask(&self, pathway_id: Uuid, asked_by: &str, ctx: &UserContext) -> Result<Uuid> {
        let asked_by =
            crate::validation::named_person(asked_by, "a check names who asked (asked_by)")?;
        let txn = self.db.begin_txn().await?;
        let person = txn
            .one(Stmt::new(
                "SELECT person_id FROM rtt_pathways WHERE id = $1 AND stopped_at IS NULL",
                [pathway_id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("open pathway {pathway_id}")))?;
        let person_id: Uuid = person.col("person_id")?;
        let id = Uuid::new_v4();
        txn
            .run(Stmt::new("INSERT INTO still_needed_checks (id, pathway_id, person_id, asked_by) VALUES ($1,$2,$3,$4)",
                [id.into(), pathway_id.into(), person_id.into(), asked_by.into()],
            ))
.await?;
        AuditLogRepository::log(
            &txn,
            "rtt_pathway",
            pathway_id,
            "still_needed_asked",
            None,
            Some(serde_json::json!({ "check_id": id, "asked_by": asked_by })),
            ctx,
        )
        .await?;
        // A campaign that has yet to ask this patient has its answer to come from this check (FND-80).
        let item = txn
            .one(Stmt::new(
                "UPDATE validation_items SET state = 'asked', asked_by = $2, asked_at = now(), check_id = $3 \
                 WHERE pathway_id = $1 AND state = 'selected' RETURNING id",
                [pathway_id.into(), asked_by.into(), id.into()],
            ))
            .await?;
        if let Some(item) = item {
            AuditLogRepository::log(
                &txn,
                "validation_item",
                item.col("id")?,
                "asked",
                None,
                Some(serde_json::json!({ "asked_by": asked_by, "check_id": id })),
                ctx,
            )
            .await?;
        }
        txn.commit().await?;
        Ok(id)
    }

    /// Record the answer. Audited. Changes nothing else: the patient stays on every list and the clock runs.
    pub async fn answer(
        &self,
        check_id: Uuid,
        answer: &str,
        recorded_by: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        if !ANSWERS.contains(&answer) {
            return Err(Error::validation(format!(
                "answer must be one of {}",
                ANSWERS.join(", ")
            )));
        }
        let recorded_by = crate::validation::named_person(
            recorded_by,
            "an answer is recorded by a named person (recorded_by)",
        )?;
        let txn = self.db.begin_txn().await?;
        let row = txn
            .one(Stmt::new(
                "UPDATE still_needed_checks SET answer = $2, recorded_by = $3, answered_at = now() \
                 WHERE id = $1 AND answer IS NULL RETURNING pathway_id",
                [check_id.into(), answer.into(), recorded_by.into()],
            ))
            .await?
            .ok_or_else(|| Error::conflict("that check is unknown or already answered"))?;
        let pathway_id: Uuid = row.col("pathway_id")?;
        AuditLogRepository::log_with(
            &txn,
            "rtt_pathway",
            pathway_id,
            "still_needed_answered",
            None,
            Some(serde_json::json!({ "check_id": check_id, "answer": answer, "recorded_by": recorded_by })),
            Some(answer),
            None,
            ctx,
        )
        .await?;
        Self::answer_campaign(&txn, pathway_id, check_id, answer, recorded_by, ctx).await?;
        txn.commit().await?;
        Ok(())
    }

    /// The same answer for the campaign that is asking about this pathway, if there is one, so that nobody decides
    /// without it (FND-80). It replaces an earlier one. "No reply" is not an answer there: the letter follows.
    async fn answer_campaign(
        txn: &Txn,
        pathway_id: Uuid,
        check_id: Uuid,
        answer: &str,
        recorded_by: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        if answer == "no_reply" {
            return Ok(());
        }
        let item = txn
            .one(Stmt::new(
                "UPDATE validation_items SET state = 'answered', answer = $2, answered_at = now(), check_id = $3 \
                 WHERE pathway_id = $1 AND state IN ('selected','asked','answered','letter_sent') RETURNING id",
                [pathway_id.into(), answer.into(), check_id.into()],
            ))
            .await?;
        let Some(item) = item else {
            return Ok(());
        };
        AuditLogRepository::log_with(
            txn,
            "validation_item",
            item.col("id")?,
            "answered",
            None,
            Some(serde_json::json!({ "answer": answer, "recorded_by": recorded_by, "check_id": check_id })),
            Some(answer),
            None,
            ctx,
        )
        .await
    }
}
