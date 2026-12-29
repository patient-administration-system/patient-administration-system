//! Clinic session templates and slot types (NEW-8).
//!
//! A template belongs to a schedule and is versioned. A version names a weekday, a start time in the
//! configured clinic time zone (`PAS_TIMEZONE`), a slot length and the run of slot types that make up one session, for example six `new`, four
//! `follow_up` and two `urgent` (the last two ring-fenced). **A version can generate nothing until a second,
//! named person approves it**: the approver must differ from the proposer. Generating slots for a range of
//! days is reproducible: the same version and the same days always make the same slots, and doing it again
//! adds none (a slot remembers its template and start time, and the pair is unique).
//!
//! **Ring-fencing** keeps a slot out of every *automatic* choice: a referral's first available slot, the
//! rebooking options, and IHE `$find`. A named person can still book it by choosing it, and can lift the
//! ring-fence. It is a hold for a purpose (urgent, a named pathway); it removes nothing from a patient who
//! asks for it (NFR-11), and no score ever sets it.
//!
//! What this is not: an overbooking planner (plan §7), and it does not rewrite slots already made when a new
//! version is approved: the new version applies to days generated after that.

pub mod report;

use crate::db::sql::{Conn, Pool, Stmt, Transact};
use jiff::Timestamp;
use jiff::civil::{Date, Time};
use uuid::Uuid;

use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::row::RowExt;
use crate::validation::named_person;
use crate::{Error, Result};

pub use patient_administration_system_domain::clinic_templates::*;

pub struct TemplateService {
    db: Pool,
}

impl TemplateService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }

    /// Start a template on a schedule. A named person; audited. It has no versions, so it makes no slots.
    pub async fn create(
        &self,
        schedule_id: Uuid,
        name: &str,
        created_by: &str,
        ctx: &UserContext,
    ) -> Result<Uuid> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            return Err(Error::validation("name must be 1 to 100 characters"));
        }
        let by = named_person(
            created_by,
            "created_by: the person creating the template is required",
        )?;
        let txn = self.db.begin_txn().await?;
        txn.one(Stmt::new(
            "SELECT id FROM schedules WHERE id = $1",
            [schedule_id.into()],
        ))
        .await?
        .ok_or_else(|| Error::not_found(format!("schedule {schedule_id}")))?;
        let id = Uuid::new_v4();
        txn.run(Stmt::new("INSERT INTO session_templates (id, schedule_id, name, created_by) VALUES ($1, $2, $3, $4)",
            [id.into(), schedule_id.into(), name.into(), by.into()],
        ))
.await?;
        AuditLogRepository::log(
            &txn,
            "session_template",
            id,
            "create",
            None,
            Some(serde_json::json!({ "schedule_id": schedule_id, "name": name, "created_by": by })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok(id)
    }

    /// Propose the next version of a template. It cannot generate anything until another person approves it.
    /// The first day it applies to cannot be in the past. Returns the new version number.
    pub async fn propose(
        &self,
        template_id: Uuid,
        v: &VersionInput,
        now: Timestamp,
        ctx: &UserContext,
    ) -> Result<i32> {
        if !(1..=7).contains(&v.weekday) {
            return Err(Error::validation(
                "weekday must be 1 (Monday) to 7 (Sunday)",
            ));
        }
        if !(5_i32..=240_i32).contains(&v.slot_minutes) {
            return Err(Error::validation("slot_minutes must be between 5 and 240"));
        }
        validate_lines(&v.lines)?;
        let by = named_person(
            &v.proposed_by,
            "proposed_by: the person proposing is required",
        )?;
        if v.effective_from
            < now
                .to_zoned_datetime(crate::inbound::messages::timezone()?)
                .date()
        {
            return Err(Error::validation("effective_from cannot be in the past"));
        }
        let txn = self.db.begin_txn().await?;
        // Serialise proposals and generation on the template.
        txn.one(Stmt::new(
            "SELECT id FROM session_templates WHERE id = $1 FOR UPDATE",
            [template_id.into()],
        ))
        .await?
        .ok_or_else(|| Error::not_found(format!("session template {template_id}")))?;
        let next: i32 = txn
            .one(Stmt::new("SELECT (coalesce(max(version), 0) + 1)::integer AS n FROM session_template_versions \
                 WHERE template_id = $1",
                [template_id.into()],
            ))
.await?
            .ok_or_else(|| Error::internal("no row from max(version)"))?
            .col("n")?;
        let lines = serde_json::to_value(&v.lines)
            .map_err(|e| Error::internal(format!("lines could not be serialized: {e}")))?;
        txn.run(Stmt::new("INSERT INTO session_template_versions \
               (template_id, version, weekday, start_time, slot_minutes, effective_from, lines, proposed_by) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            [
                template_id.into(),
                next.into(),
                v.weekday.into(),
                v.start_time.into(),
                v.slot_minutes.into(),
                v.effective_from.into(),
                lines.clone().into(),
                by.into(),
            ],
        ))
.await?;
        AuditLogRepository::log(
            &txn,
            "session_template",
            template_id,
            "propose_version",
            None,
            Some(serde_json::json!({
                "version": next, "weekday": v.weekday, "slot_minutes": v.slot_minutes,
                "effective_from": v.effective_from, "lines": lines, "proposed_by": by
            })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok(next)
    }

    /// Approve a proposed version. A named person other than the proposer, once only; audited.
    pub async fn approve(
        &self,
        template_id: Uuid,
        version: i32,
        approved_by: &str,
        now: Timestamp,
        ctx: &UserContext,
    ) -> Result<()> {
        let by = named_person(approved_by, "approved_by: the approving person is required")?;
        let txn = self.db.begin_txn().await?;
        let row = txn
            .one(Stmt::new(
                "SELECT proposed_by, approved_by FROM session_template_versions \
                 WHERE template_id = $1 AND version = $2 FOR UPDATE",
                [template_id.into(), version.into()],
            ))
            .await?
            .ok_or_else(|| {
                Error::not_found(format!("version {version} of template {template_id}"))
            })?;
        let proposer: String = row.col("proposed_by")?;
        let approved: Option<String> = row.col("approved_by")?;
        if approved.is_some() {
            return Err(Error::conflict("that version is already approved"));
        }
        if proposer.trim().to_lowercase() == by.to_lowercase() {
            return Err(Error::conflict(
                "a different person from the proposer must approve a version",
            ));
        }
        txn.run(Stmt::new(
            "UPDATE session_template_versions SET approved_by = $3, approved_at = $4 \
             WHERE template_id = $1 AND version = $2",
            [template_id.into(), version.into(), by.into(), now.into()],
        ))
        .await?;
        AuditLogRepository::log(
            &txn,
            "session_template",
            template_id,
            "approve_version",
            None,
            Some(serde_json::json!({ "version": version, "approved_by": by, "proposed_by": proposer })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)
    }

    /// Templates (optionally of one schedule) with their versions, oldest first, up to `limit`.
    pub async fn list(
        &self,
        schedule_id: Option<Uuid>,
        rows: impl Into<crate::paging::Rows>,
    ) -> Result<Vec<TemplateView>> {
        let rows = rows.into();
        let rows = self
            .db
            .all(Stmt::new(
                "SELECT id, schedule_id, name FROM session_templates \
                 WHERE ($1::uuid IS NULL OR schedule_id = $1) ORDER BY created_at, id LIMIT $2 OFFSET $3",
                [schedule_id.into(), rows.fetch()?.into(), rows.offset()?.into()],
            ))
            .await?;
        let mut out = Vec::new();
        for r in rows {
            let id: Uuid = r.col("id")?;
            out.push(TemplateView {
                id,
                schedule_id: r.col("schedule_id")?,
                name: r.col("name")?,
                versions: self.versions(id).await?,
            });
        }
        Ok(out)
    }

    async fn versions(&self, template_id: Uuid) -> Result<Vec<VersionView>> {
        self.db
            .all(Stmt::new("SELECT version, weekday, start_time, slot_minutes, effective_from, lines, proposed_by, \
                        approved_by FROM session_template_versions WHERE template_id = $1 ORDER BY version",
                [template_id.into()],
            ))
.await?
            .iter()
            .map(|r| {
                let lines: serde_json::Value = r.col("lines")?;
                Ok(VersionView {
                    version: r.col("version")?,
                    weekday: r.col("weekday")?,
                    start_time: r.col("start_time")?,
                    slot_minutes: r.col("slot_minutes")?,
                    effective_from: r.col("effective_from")?,
                    lines: serde_json::from_value(lines)
                        .map_err(|e| Error::internal(format!("stored lines unreadable: {e}")))?,
                    proposed_by: r.col("proposed_by")?,
                    approved_by: r.col("approved_by")?,
                })
            })
            .collect()
    }

    /// Make the slots for every day in `[from, to]`, from the approved version in force on that day (the
    /// highest approved version whose `effective_from` is on or before it). Days that are not that version's
    /// weekday make nothing. Reproducible and idempotent. Not before today, and at most 92 days at once.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
    )]
    pub async fn generate(
        &self,
        template_id: Uuid,
        from: Date,
        to: Date,
        generated_by: &str,
        now: Timestamp,
        ctx: &UserContext,
    ) -> Result<Generated> {
        let by = named_person(
            generated_by,
            "generated_by: the person generating slots is required",
        )?;
        if to < from {
            return Err(Error::validation("to cannot be before from"));
        }
        if crate::time::day_count(from, to) >= MAX_GENERATE_DAYS {
            return Err(Error::validation(format!(
                "generate at most {MAX_GENERATE_DAYS} days at a time"
            )));
        }
        let tz = crate::inbound::messages::timezone()?;
        if from < now.to_zoned_datetime(tz.clone()).date() {
            return Err(Error::validation(
                "slots cannot be generated for a day in the past",
            ));
        }
        let txn = self.db.begin_txn().await?;
        let schedule_id: Uuid = txn
            .one(Stmt::new(
                "SELECT schedule_id FROM session_templates WHERE id = $1 FOR UPDATE",
                [template_id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("session template {template_id}")))?
            .col("schedule_id")?;
        // Approved versions, oldest first, so the last that applies on a day wins.
        let versions = txn
            .all(Stmt::new(
                "SELECT version, weekday, start_time, slot_minutes, effective_from, lines \
                 FROM session_template_versions WHERE template_id = $1 AND approved_by IS NOT NULL \
                 ORDER BY effective_from, version",
                [template_id.into()],
            ))
            .await?;
        struct V {
            version: i32,
            weekday: i16,
            start_time: Time,
            slot_minutes: i32,
            effective_from: Date,
            lines: Vec<Line>,
        }
        let versions = versions
            .iter()
            .map(|r| {
                let lines: serde_json::Value = r.col("lines")?;
                Ok(V {
                    version: r.col("version")?,
                    weekday: r.col("weekday")?,
                    start_time: r.col("start_time")?,
                    slot_minutes: r.col("slot_minutes")?,
                    effective_from: r.col("effective_from")?,
                    lines: serde_json::from_value(lines)
                        .map_err(|e| Error::internal(format!("stored lines unreadable: {e}")))?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut out = Generated::default();
        let mut made: Vec<Uuid> = Vec::new();
        let mut day = from;
        while day <= to {
            // The latest-effective approved version on or before the day.
            match versions.iter().rfind(|v| v.effective_from <= day) {
                None => {
                    out.days_without_approved_version =
                        crate::arith::add("days counted", out.days_without_approved_version, 1)?;
                }
                Some(v) if i16::from(day.weekday().to_monday_one_offset()) == v.weekday => {
                    match plan_session(day, v.start_time, v.slot_minutes, &v.lines, &tz) {
                        None => {
                            out.days_skipped_clock_change = crate::arith::add(
                                "days counted",
                                out.days_skipped_clock_change,
                                1,
                            )?;
                        }
                        Some(plan) => {
                            for p in plan {
                                let id = Uuid::new_v4();
                                let n = txn
                                    .run(Stmt::new("INSERT INTO slots (id, schedule_id, start_datetime, end_datetime, \
                                           status, slot_type, ring_fenced, template_id, template_version, \
                                           created_at, updated_at) \
                                         VALUES ($1, $2, $3, $4, 'free', $5, $6, $7, $8, now(), now()) \
                                         ON CONFLICT (template_id, start_datetime) \
                                           WHERE template_id IS NOT NULL DO NOTHING",
                                        [
                                            id.into(),
                                            schedule_id.into(),
                                            p.start.into(),
                                            p.end.into(),
                                            p.slot_type.into(),
                                            p.ring_fenced.into(),
                                            template_id.into(),
                                            v.version.into(),
                                        ],
                                    ))
.await?
                                    .rows_affected();
                                if n == 1 {
                                    made.push(id);
                                    out.created += 1;
                                } else {
                                    out.already_there += 1;
                                }
                            }
                        }
                    }
                }
                Some(_) => {}
            }
            // The end of the calendar ends the range.
            let Ok(next) = day.checked_add(crate::time::days(1)) else {
                break;
            };
            day = next;
        }
        // While the clinician or room is away the slots are made, but closed; withdrawing the absence opens them.
        crate::db::repositories::schedule::ScheduleRepository::lock_owner(&txn, schedule_id)
            .await?;
        let closed = crate::absences::block_free(&txn, &made).await?;
        AuditLogRepository::log(
            &txn,
            "session_template",
            template_id,
            "generate_slots",
            None,
            Some(serde_json::json!({
                "from": from, "to": to, "generated_by": by,
                "created": out.created, "already_there": out.already_there, "closed_by_absence": closed
            })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        Ok(out)
    }

    /// Ring-fence a free slot still to come, or lift the ring-fence. A named person; audited.
    pub async fn set_ring_fence(
        &self,
        slot_id: Uuid,
        ring_fenced: bool,
        set_by: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        self.set_ring_fence_if_unchanged(slot_id, ring_fenced, set_by, None, ctx)
            .await
    }

    /// [`Self::set_ring_fence`] that refuses with `PreconditionFailed` when the slot has changed since the
    /// caller read it (OFH-11). `expected` `None` skips the comparison; the row is locked either way.
    pub async fn set_ring_fence_if_unchanged(
        &self,
        slot_id: Uuid,
        ring_fenced: bool,
        set_by: &str,
        expected: Option<jiff::Timestamp>,
        ctx: &UserContext,
    ) -> Result<()> {
        let by = named_person(
            set_by,
            "set_by: the person changing the ring-fence is required",
        )?;
        let txn = self.db.begin_txn().await?;
        let row = txn
            .one(Stmt::new("SELECT ring_fenced, status, updated_at, start_datetime > now() AS future FROM slots \
                 WHERE id = $1 FOR UPDATE",
                [slot_id.into()],
            ))
.await?
            .ok_or_else(|| Error::not_found(format!("slot {slot_id}")))?;
        let old: bool = row.col("ring_fenced")?;
        let stored: jiff::Timestamp = row.col("updated_at")?;
        if !crate::api::rest::concurrency::is_current(stored, expected) {
            return Err(Error::precondition_failed(
                "the slot has changed since it was read; read it again",
            ));
        }
        let status: String = row.col("status")?;
        let future: bool = row.col("future")?;
        if status != "free" || !future {
            return Err(Error::conflict(
                "only a free slot still to come can be ring-fenced or released",
            ));
        }
        txn.run(Stmt::new(
            "UPDATE slots SET ring_fenced = $2, updated_at = now() WHERE id = $1",
            [slot_id.into(), ring_fenced.into()],
        ))
        .await?;
        AuditLogRepository::log(
            &txn,
            "slot",
            slot_id,
            "set_ring_fence",
            Some(serde_json::json!({ "ring_fenced": old })),
            Some(serde_json::json!({ "ring_fenced": ring_fenced, "set_by": by })),
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<Line> {
        vec![
            Line {
                slot_type: "new".into(),
                slots: 2,
                ring_fenced: false,
            },
            Line {
                slot_type: "urgent".into(),
                slots: 1,
                ring_fenced: true,
            },
        ]
    }

    #[tokio::test]
    async fn validation_guards_reject_bad_name_weekday_minutes_and_past_dates() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = TemplateService::new(pool);
        let ctx = UserContext::system();
        let now: Timestamp = "2026-06-15T12:00:00Z".parse().expect("now");

        assert!(
            svc.create(Uuid::new_v4(), "   ", "Dr Evans", &ctx)
                .await
                .is_err()
        );
        assert!(
            svc.create(Uuid::new_v4(), &"x".repeat(101), "Dr Evans", &ctx)
                .await
                .is_err()
        );

        let mut input = VersionInput {
            weekday: 0,
            start_time: jiff::civil::time(9, 0, 0, 0),
            slot_minutes: 20,
            effective_from: jiff::civil::date(2026, 7, 1),
            lines: lines(),
            proposed_by: "Dr Evans".into(),
        };
        assert!(
            svc.propose(Uuid::new_v4(), &input, now, &ctx)
                .await
                .is_err()
        );
        input.weekday = 2;
        input.slot_minutes = 4;
        assert!(
            svc.propose(Uuid::new_v4(), &input, now, &ctx)
                .await
                .is_err()
        );
        input.slot_minutes = 241;
        assert!(
            svc.propose(Uuid::new_v4(), &input, now, &ctx)
                .await
                .is_err()
        );
        input.slot_minutes = 20;
        input.effective_from = jiff::civil::date(2026, 6, 1);
        assert!(
            svc.propose(Uuid::new_v4(), &input, now, &ctx)
                .await
                .is_err()
        );

        // Generate in the past is rejected before DB.
        assert!(
            svc.generate(
                Uuid::new_v4(),
                jiff::civil::date(2026, 6, 1),
                jiff::civil::date(2026, 6, 2),
                "Dr Evans",
                now,
                &ctx
            )
            .await
            .is_err()
        );
    }
}
