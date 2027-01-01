//! Part of [`super`]: rollout.

use super::*;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt, Transact};
use patient_administration_system_domain::arith::in_range;

crate::string_enum! {
    /// Where a clinic is in the no-show rollout, as `noshow_rollout.stage` stores it (QUAL-28): recording in
    /// shadow (the default for a clinic with no row), or live.
    pub enum RolloutStage {
        Shadow = "shadow",
        Live = "live",
    }
}

/// One clinic's stage: recording in shadow, or live, and whether it has been in shadow long enough to go live.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct RolloutRow {
    pub service_type: String,
    pub stage: RolloutStage,
    #[schema(required = true)]
    pub changed_by: Option<String>,
    #[schema(required = true)]
    pub live_since: Option<Timestamp>,
    pub assessments: i64,
    pub days_in_shadow: i64,
    pub may_go_live: bool,
}

impl NoShowService {
    /// Every clinic seen so far with its stage and how long it has been recording in shadow.
    pub async fn rollout(&self) -> Result<Vec<RolloutRow>> {
        let rows = self
            .db
            .all(Stmt::new("SELECT s.svc, COALESCE(r.stage, 'shadow') AS stage, r.changed_by, r.live_since, s.first_at, s.n \
                 FROM (SELECT sc.service_type AS svc, min(n.computed_at) AS first_at, count(*) AS n \
                       FROM noshow_assessments n JOIN appointments a ON a.id = n.appointment_id \
                       JOIN slots sl ON sl.id = a.slot_id JOIN schedules sc ON sc.id = sl.schedule_id WHERE n.model_version = $1 AND a.deleted_at IS NULL AND n.computed_at < a.start_datetime GROUP BY 1) s \
                 LEFT JOIN noshow_rollout r ON r.service_type = s.svc ORDER BY s.svc",
                [Weights::from_env()?.version()?.into()],
            ))
.await?;
        let min = shadow_min_days()?;
        rows.iter()
            .map(|r| {
                let first: Timestamp = r.col("first_at")?;
                let days = crate::time::whole_days(Timestamp::now().duration_since(first));
                Ok(RolloutRow {
                    service_type: r.col::<String>("svc")?,
                    stage: r.col::<String>("stage")?.parse()?,
                    changed_by: r.col::<Option<String>>("changed_by")?,
                    live_since: r.col::<Option<Timestamp>>("live_since")?,
                    assessments: r.col::<i64>("n")?,
                    days_in_shadow: days,
                    may_go_live: days >= min,
                })
            })
            .collect()
    }

    /// Move one clinic between shadow and live. Going live needs: the score active (both reviews), a named
    /// person, a note saying why this clinic now, and at least [`shadow_min_days`] of shadow data for it,
    /// so the first real use of the score at a clinic follows a period of checking it against what happened.
    /// Going back to shadow is always allowed; calls already on the list stay for a person to clear.
    pub async fn set_stage(
        &self,
        service_type: &str,
        stage: &str,
        changed_by: &str,
        note: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        let stage: RolloutStage = stage
            .parse()
            .map_err(|_| Error::validation("stage must be shadow or live"))?;
        let (svc, by, note) = (service_type.trim(), changed_by.trim(), note.trim());
        if svc.is_empty() || by.is_empty() {
            return Err(Error::validation(
                "name the clinic (service type) and the person making the change",
            ));
        }
        if stage == RolloutStage::Live {
            if note.chars().count() < 20 {
                return Err(Error::validation(
                    "going live needs a note (20 characters or more) saying why this clinic, now",
                ));
            }
            let version = self.require_active().await?;
            let row = self
                .db
                .one(Stmt::new("SELECT min(n.computed_at) AS first_at FROM noshow_assessments n \
                     JOIN appointments a ON a.id = n.appointment_id JOIN slots sl ON sl.id = a.slot_id \
                     JOIN schedules sc ON sc.id = sl.schedule_id WHERE sc.service_type = $1 AND n.model_version = $2 AND a.deleted_at IS NULL AND n.computed_at < a.start_datetime",
                    [svc.into(),version.into()],
                ))
.await?;
            // `min` of no rows is NULL: no assessment yet is `None`; an unreadable column is an error.
            let first: Option<Timestamp> = row
                .map(|r| r.col::<Option<Timestamp>>("first_at"))
                .transpose()?
                .flatten();
            let days = first.map_or(0, |f| {
                crate::time::whole_days(Timestamp::now().duration_since(f))
            });
            let needed = shadow_min_days()?;
            if days < needed {
                return Err(Error::conflict(format!(
                    "{svc} has {days} days of shadow data; at least {} are needed before it goes live",
                    needed
                )));
            }
        }
        let txn = self.db.begin_txn().await?;
        txn.run(Stmt::new(
            "INSERT INTO noshow_rollout (service_type, stage, changed_by, note, live_since) \
             VALUES ($1,$2,$3,$4, CASE WHEN $2 = 'live' THEN now() END) \
             ON CONFLICT (service_type) DO UPDATE SET stage = $2, changed_by = $3, note = $4, changed_at = now(), \
               live_since = CASE WHEN $2 = 'live' AND noshow_rollout.stage <> 'live' THEN now() ELSE noshow_rollout.live_since END",
            [svc.into(), stage.as_str().into(), by.into(), note.into()],
        ))
        .await?;
        // When it was live, each time, for the evaluation (FND-233).
        let period = match stage {
            RolloutStage::Live => {
                "INSERT INTO noshow_live_periods (service_type, began_at) \
                            SELECT service_type, live_since FROM noshow_rollout WHERE service_type = $1 ON CONFLICT DO NOTHING"
            }
            RolloutStage::Shadow => {
                "UPDATE noshow_live_periods SET ended_at = now() WHERE service_type = $1 AND ended_at IS NULL"
            }
        };
        txn.run(Stmt::new(period, [svc.into()])).await?;
        AuditLogRepository::log_with(
            &txn,
            "noshow_model",
            Uuid::new_v5(&Uuid::NAMESPACE_OID, svc.as_bytes()),
            &format!("rollout_{stage}"),
            None,
            Some(serde_json::json!({ "service_type": svc, "changed_by": by })),
            Some(stage.as_str()),
            None,
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)
    }

    /// Is it working? Two views, both with small cells withheld and no identifiers:
    ///
    /// - **calibration**: the stored probability (made before the visit, which shadow mode guarantees) against
    ///   what happened, by tenth of predicted. This is what a person reads before setting
    ///   `PAS_NOSHOW_SHOW_PERCENT`, and what shows whether the weights are any good.
    /// - **clinics**: for each clinic, the no-show rate before and after it went live, next to the rate at the
    ///   clinics still in shadow over the same period. The stepped rollout makes the not-yet-live clinics the
    ///   comparison, so nobody is held back from support to make one. A difference that shows in the live
    ///   clinics and not in the others is the evidence the score raises attendance; a drift in both is not.
    #[expect(
        clippy::float_arithmetic,
        reason = "RCA-FLT-2: the difference of two averages the database gave"
    )]
    pub async fn evaluation(&self, days: i64, k: Option<i64>) -> Result<Evaluation> {
        let k = k.unwrap_or(0).max(AnalyticsService::minimum_k()?);
        let days = i32::try_from(in_range("days", days, 7, 1825)?)
            .map_err(|_| Error::validation("days must be from 7 to 1825"))?;
        let version = Weights::from_env()?.version()?;
        let r3 = |x: f64| crate::arith::round_to(x, 3);
        let rows = self
            .db
            .all(Stmt::new("SELECT floor(n.probability * 10)::int AS tenth, count(*)::bigint AS n, avg(n.probability)::float8 AS predicted, \
                   avg((a.status = 'no_show')::int)::float8 AS observed \
                 FROM noshow_assessments n JOIN appointments a ON a.id = n.appointment_id \
                 WHERE a.status IN ('fulfilled','arrived','no_show') AND a.start_datetime > now() - make_interval(days => $1) \
                   AND n.model_version = $2 AND n.computed_at < a.start_datetime AND a.start_datetime < now() AND a.deleted_at IS NULL \
                 GROUP BY 1 ORDER BY 1",
                [days.into(),version.clone().into()],
            ))
.await?;
        let counts: Vec<(Vec<(String, String)>, i64)> = rows
            .iter()
            .map(|r| {
                let t: i32 = r.col("tenth")?;
                Ok((
                    // A probability of exactly 1 falls in the tenth above 9 and is shown with the top tenth.
                    vec![("tenth".to_string(), t.min(9_i32).to_string())],
                    r.col::<i64>("n")?,
                ))
            })
            .collect::<Result<_>>()?;
        let cells = suppress(counts, k);
        let calibration: Vec<CalibrationCell> = rows
            .iter()
            .zip(cells)
            .map(|(r, c)| {
                let t = c
                    .dims
                    .first()
                    .map(|d| d.1.clone())
                    .ok_or_else(|| Error::internal("a calibration cell has no tenth"))?;
                Ok(if c.suppressed {
                    CalibrationCell {
                        predicted_tenth: t,
                        appointments: None,
                        mean_predicted: None,
                        observed_no_show_rate: None,
                        gap: None,
                        suppressed: true,
                    }
                } else {
                    // Each tenth listed has at least one appointment, so both averages exist.
                    let (p, o): (f64, f64) = (r.col("predicted")?, r.col("observed")?);
                    CalibrationCell {
                        predicted_tenth: t,
                        appointments: c.count,
                        mean_predicted: Some(r3(p)),
                        observed_no_show_rate: Some(r3(o)),
                        gap: Some(r3(p - o)),
                        suppressed: false,
                    }
                })
            })
            .collect::<Result<_>>()?;

        // Per clinic, for the last time it went live: the visits before it that were not live, those while it was, and in the
        // same weeks those at clinics that were in shadow then.
        let clinic_rows = self
            .db
            .all(Stmt::new("WITH o AS ( \
                   SELECT COALESCE(sc.service_type,'unknown') AS svc, a.start_datetime AS at, (a.status = 'no_show') AS missed \
                   FROM appointments a LEFT JOIN slots sl ON sl.id = a.slot_id LEFT JOIN schedules sc ON sc.id = sl.schedule_id \
                   WHERE a.deleted_at IS NULL AND a.status IN ('fulfilled','arrived','no_show') \
                     AND a.start_datetime < now() AND a.start_datetime > now() - make_interval(days => $1)), \
                 s AS (SELECT o.*, EXISTS (SELECT 1 FROM noshow_live_periods x WHERE x.service_type = o.svc \
                     AND o.at >= x.began_at AND (x.ended_at IS NULL OR o.at < x.ended_at)) AS live FROM o), \
                 r AS (SELECT DISTINCT ON (service_type) service_type, began_at, COALESCE(ended_at, 'infinity') AS ended_at \
                       FROM noshow_live_periods ORDER BY service_type, began_at DESC) \
                 SELECT r.service_type AS svc, r.began_at AS live_since, \
                   count(*) FILTER (WHERE s.at < r.began_at AND NOT s.live)::bigint AS before_n, \
                   count(*) FILTER (WHERE s.at < r.began_at AND NOT s.live AND s.missed)::bigint AS before_missed, \
                   count(*) FILTER (WHERE s.at >= r.began_at AND s.live)::bigint AS after_n, \
                   count(*) FILTER (WHERE s.at >= r.began_at AND s.live AND s.missed)::bigint AS after_missed, \
                   (SELECT count(*) FROM s o2 WHERE o2.at >= r.began_at AND o2.at < r.ended_at AND NOT o2.live)::bigint AS shadow_n, \
                   (SELECT count(*) FROM s o2 WHERE o2.at >= r.began_at AND o2.at < r.ended_at AND NOT o2.live AND o2.missed)::bigint \
                     AS shadow_missed \
                 FROM r LEFT JOIN s ON s.svc = r.service_type \
                 GROUP BY r.service_type, r.began_at, r.ended_at ORDER BY r.service_type",
                [days.into()],
            ))
.await?;
        let window = |m: i64, n: i64| RateWindow {
            // A rate is shown only if every count behind it is at least k, so a hidden figure cannot be
            // recovered from a published one.
            no_show_rate: (n >= k)
                .then(|| crate::arith::ratio(m, n).map(r3))
                .flatten(),
            appointments: (n >= k).then_some(n),
        };
        let clinics: Vec<ClinicEffect> = clinic_rows
            .iter()
            .map(|r| {
                // Every count is a `count(*)`, so none is NULL; a column that cannot be read is an error.
                let g = |c: &str| r.col::<i64>(c);
                Ok(ClinicEffect {
                    service_type: r.col::<String>("svc")?,
                    live_since: Some(r.col::<Timestamp>("live_since")?),
                    before: window(g("before_missed")?, g("before_n")?),
                    after: window(g("after_missed")?, g("after_n")?),
                    same_period_clinics_still_in_shadow: window(
                        g("shadow_missed")?,
                        g("shadow_n")?,
                    ),
                })
            })
            .collect::<Result<_>>()?;
        Ok(Evaluation {
            model_version: version,
            days: i64::from(days),
            k,
            calibration,
            clinics,
            how_to_read: "Calibration compares the probability recorded before each visit with what happened; read it before showing any percentage. Clinics compares the no-show rate before and after a clinic went live with the clinics still in shadow over the same period; a fall in the live clinics that is not matched in the others is the evidence the score helps. Nobody is withheld from support to make a comparison: the standard reminders apply everywhere and the score only adds calls.".into(),
        })
    }
}

/// Predicted against observed for one tenth of predicted probability. A tenth under the minimum size is
/// listed with `suppressed: true` and none of the figures.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CalibrationCell {
    pub predicted_tenth: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub appointments: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub mean_predicted: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub observed_no_show_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub gap: Option<f64>,
    pub suppressed: bool,
}

/// A no-show rate over a period, or `null` for either figure when a count behind it is under the minimum.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RateWindow {
    #[schema(required = true)]
    pub no_show_rate: Option<f64>,
    #[schema(required = true)]
    pub appointments: Option<i64>,
}

/// One clinic's rate before and after it went live, beside the clinics still in shadow.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ClinicEffect {
    pub service_type: String,
    #[schema(required = true)]
    pub live_since: Option<Timestamp>,
    pub before: RateWindow,
    pub after: RateWindow,
    pub same_period_clinics_still_in_shadow: RateWindow,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Evaluation {
    pub model_version: String,
    pub days: i64,
    pub k: i64,
    pub calibration: Vec<CalibrationCell>,
    pub clinics: Vec<ClinicEffect>,
    pub how_to_read: String,
}
