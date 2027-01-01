//! Part of [`super`]: assess.

use super::*;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt};

/// The most appointments one daily assessment run covers, soonest first. Each is several reads and a write, so
/// a run must end. Stopping here loses nothing that matters: the call list looks days ahead, and an appointment
/// beyond the limit is assessed by a later run as it comes closer.
const DAILY_ASSESSMENTS: i64 = 20_000;

impl NoShowService {
    /// Only a closed approval gate is a successful no-op. Errors reach the lease runner.
    pub async fn scheduled_pass(&self) -> Result<Option<usize>> {
        if !self.status().await?.active {
            return Ok(None);
        }
        self.recalculate_all(&UserContext::system()).await.map(Some)
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "RCA-CONV-4: the lead time is a span of seconds between two dates, under 6.4e11, far below 2^53"
    )]
    #[expect(
        clippy::float_arithmetic,
        reason = "RCA-FLT-2: a lead time in seconds shown in days"
    )]
    pub(super) async fn inputs_for(
        &self,
        appointment_id: Uuid,
    ) -> Result<Option<(Uuid, Inputs, Timestamp)>> {
        let tz = crate::inbound::messages::timezone()?;
        let Some(r) = self
            .db
            .one(Stmt::new("SELECT a.person_id, a.start_datetime, a.created_at, a.updated_at, d.age_band, \
                   (SELECT count(*) FROM appointments p WHERE p.person_id = a.person_id AND p.id <> a.id \
                      AND p.deleted_at IS NULL AND p.start_datetime < now() AND p.status = 'no_show')::bigint AS missed, \
                   (SELECT count(*) FROM appointments p WHERE p.person_id = a.person_id AND p.id <> a.id \
                      AND p.deleted_at IS NULL AND p.start_datetime < now() AND p.status IN ('fulfilled','arrived'))::bigint AS attended \
                 FROM appointments a LEFT JOIN person_demographics d ON d.person_id = a.person_id \
                 WHERE a.id = $1 AND a.deleted_at IS NULL AND a.status = 'booked' AND a.start_datetime > now()",
                [appointment_id.into()],
            ))
.await?
        else {
            return Ok(None);
        };
        let start: Timestamp = r.col("start_datetime")?;
        let created: Timestamp = r.col("created_at")?;
        let updated: Timestamp = r.col("updated_at")?;
        let local = start.to_zoned_datetime(tz.clone());
        Ok(Some((
            r.col("person_id")?,
            Inputs {
                past_missed: r.col("missed")?,
                past_attended: r.col("attended")?,
                lead_days: (start.duration_since(created).as_secs() as f64 / 86_400.0).max(0.0),
                age_band: r.col("age_band")?,
                weekday: usize::try_from(local.weekday().to_monday_zero_offset())
                    .map_err(|_| Error::internal("weekday is out of range"))?,
                hour: u32::try_from(local.hour()).unwrap_or(0),
            },
            updated,
        )))
    }

    /// Score one booked appointment, once a day (a rerun the same day changes nothing unless the appointment
    /// changed), and put it on the staff priority list if it is above the high threshold.
    pub async fn assess(&self, appointment_id: Uuid) -> Result<Shown> {
        let version = self.require_active().await?;
        if let Some(existing) = self.stored(appointment_id, &version, true).await? {
            return Ok(existing);
        }
        let (_, inputs, updated) = self
            .inputs_for(appointment_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("appointment {appointment_id}")))?;
        let weights = Weights::from_env()?;
        if weights.version()? != version {
            return Err(Error::conflict("no-show configuration changed"));
        }
        let a = compute(&inputs, &weights);
        // Recheck the booking under a row lock so completion or rescheduling cannot
        // race the write. Use the database clock for both sides of the visit boundary.
        let written = self.db
            .run(Stmt::new("INSERT INTO noshow_assessments (appointment_id, probability, factors, sample_size, model_version, computed_at, computed_on) \
                 SELECT id,$2,$3,$4,$5,now(),(now() AT TIME ZONE 'UTC')::date FROM ( \
                   SELECT id FROM appointments WHERE id = $1 AND updated_at = $6 AND deleted_at IS NULL \
                     AND status = 'booked' AND start_datetime > now() FOR UPDATE) booked \
                 ON CONFLICT (appointment_id) DO UPDATE SET probability = $2, factors = $3, \
                 sample_size = $4, model_version = $5, computed_at = EXCLUDED.computed_at, computed_on = EXCLUDED.computed_on",
                [
                    appointment_id.into(),
                    a.probability.into(),
                    patient_administration_system_domain::jsonx::snapshot(&a.factors).into(),
                    crate::arith::narrow::<i32, _>("sample size", a.sample_size)?.into(),
                    version.clone().into(),
                    updated.into(),
                ],
            ))
.await?;
        if written.rows_affected() == 0 {
            return Err(Error::conflict("appointment changed during assessment"));
        }
        self.stored(appointment_id, &version, false)
            .await?
            .ok_or_else(|| Error::internal("assessment vanished"))
    }

    async fn stored(
        &self,
        appointment_id: Uuid,
        version: &str,
        current_only: bool,
    ) -> Result<Option<Shown>> {
        let medium = medium_threshold()?;
        let show_percent = percent_shown()?;
        self.db
            .one(Stmt::new("SELECT probability, factors, sample_size, model_version, computed_at, \
                   EXISTS (SELECT 1 FROM staff_call_tasks t WHERE t.appointment_id = noshow_assessments.appointment_id AND t.reason = 'high_risk') AS listed \
                 FROM noshow_assessments JOIN appointments a ON a.id = appointment_id \
                 WHERE appointment_id = $1 AND model_version = $2 AND a.deleted_at IS NULL \
                   AND computed_at < a.start_datetime \
                   AND (NOT $3 OR a.status <> 'booked' OR a.start_datetime <= now() OR \
                     (computed_on = (now() AT TIME ZONE 'UTC')::date AND a.updated_at <= computed_at))",
                [appointment_id.into(), version.into(), current_only.into()],
            ))
.await?
            .map(|r| {
                let p: f64 = r.col("probability")?;
                let factors: serde_json::Value = r.col("factors")?;
                Ok(Shown {
                    appointment_id,
                    probability: p,
                    probability_percent: show_percent.then(|| crate::arith::percent(p)),
                    band: if r.col::<bool>("listed")? {
                        Band::High
                    } else {
                        band(p, medium)
                    },
                    // A stored factor list that does not read back is corrupt data: an error, not an empty list (RCA-IN-6).
                    factors: staff_factors(serde_json::from_value(factors)
                        .map_err(|e| Error::internal(format!("stored no-show factors do not read back: {e}")))?, show_percent),
                    sample_size: i64::from(r.col::<i32>("sample_size")?),
                    model_version: r.col("model_version")?,
                    computed_at: r.col("computed_at")?,
                })
            })
            .transpose()
    }

    /// The stored assessments for these appointments, for a page that shows many at once. Read-only (it
    /// scores nothing, so a page load never does work); empty while the score is off or for appointments the
    /// daily pass has not reached.
    pub async fn for_appointments(&self, ids: &[Uuid]) -> Result<(bool, Vec<Shown>)> {
        let status = self.status().await?;
        if !status.active || ids.is_empty() {
            return Ok((false, Vec::new()));
        }
        let ids: Vec<Uuid> = ids.iter().take(500).copied().collect();
        let visible = self.visible(&ids).await?;
        let mut out = Vec::new();
        for id in ids.iter().filter(|i| visible.contains(i)) {
            if let Some(s) = self.stored(*id, &status.model_version, false).await? {
                out.push(s);
            }
        }
        Ok((true, out))
    }

    /// The assessment of a booked appointment, made now if it has none or is out of date.
    pub async fn for_appointment(&self, appointment_id: Uuid) -> Result<Shown> {
        self.assess(appointment_id).await
    }

    /// The same, for a person at the front desk: refused for a clinic still in shadow mode, where the
    /// probability is recorded to be checked but not shown.
    pub async fn for_staff(&self, appointment_id: Uuid) -> Result<Shown> {
        self.require_active().await?;
        if !self
            .visible(&[appointment_id])
            .await?
            .contains(&appointment_id)
        {
            return Err(Error::conflict(
                "this clinic is in shadow mode: the probability is being recorded and checked, not shown",
            ));
        }
        self.assess(appointment_id).await
    }

    /// Which of these appointments belong to a clinic that is live.
    pub(super) async fn visible(&self, ids: &[Uuid]) -> Result<std::collections::HashSet<Uuid>> {
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let rows = self
            .db
            .all(Stmt::new(
                "SELECT a.id FROM appointments a JOIN slots sl ON sl.id = a.slot_id \
                 JOIN schedules sc ON sc.id = sl.schedule_id \
                 JOIN noshow_rollout r ON r.service_type = sc.service_type AND r.stage = 'live' \
                 WHERE a.id = ANY($1) AND a.deleted_at IS NULL",
                [ids.to_vec().into()],
            ))
            .await?;
        rows.iter().map(|r| r.col::<Uuid>("id")).collect()
    }

    /// The daily job: assess the booked appointments still to come, soonest first and up to
    /// [`DAILY_ASSESSMENTS`]. Idempotent within a day. Who asked is audited before anything is assessed.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
    )]
    pub async fn recalculate_all(&self, ctx: &UserContext) -> Result<usize> {
        self.require_active().await?;
        AuditLogRepository::log(
            &self.db,
            "noshow",
            Uuid::nil(),
            "recalculate",
            None,
            None,
            ctx,
        )
        .await?;
        let ids = self
            .db
            .all(Stmt::new("SELECT id FROM appointments WHERE status = 'booked' AND deleted_at IS NULL AND start_datetime > now() \
                 ORDER BY start_datetime LIMIT $1",
                [DAILY_ASSESSMENTS.into()],
            ))
.await?;
        if i64::try_from(ids.len()).is_ok_and(|n| n == DAILY_ASSESSMENTS) {
            tracing::warn!(
                limit = DAILY_ASSESSMENTS,
                "no-show assessment stopped at its limit: later appointments wait for a later run"
            );
        }
        let (mut n, mut passed_over) = (0usize, 0usize);
        for r in ids {
            let id: Uuid = r.col("id")?;
            match self.assess(id).await {
                Ok(_) => n += 1,
                // Cancelled, moved or attended since the list was read: the others still get theirs (FND-232).
                Err(Error::NotFound(_) | Error::Conflict(_)) => passed_over += 1,
                Err(e) => return Err(e),
            }
        }
        if passed_over > 0 {
            // Unless it was the score that was switched off meanwhile, which is no reason to go on.
            self.require_active().await?;
            tracing::info!(
                passed_over,
                "appointments that changed while they were assessed"
            );
        }
        self.refresh_call_list().await?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn visible_returns_empty_for_empty_id_slice() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = NoShowService::new(pool);
        assert!(svc.visible(&[]).await.expect("empty").is_empty());
    }
}
