//! Part of [`super`]: fairness.

use super::*;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt};
use patient_administration_system_domain::arith::in_range;

/// The most appointments one fairness audit reads. It holds them in memory, so it stops here and says so.
const AUDIT_APPOINTMENTS: i64 = 50_000;

impl NoShowService {
    /// Backtest the model on appointments that have already had an outcome, as the model would have scored
    /// them with only what was known then, split by deprivation quintile and language. For a reviewer: it
    /// shows whether the model's predictions fall harder on one group than the outcomes do. Cells under k are
    /// withheld. This runs whether or not the score is switched on: evidence comes before approval.
    pub async fn fairness_audit(&self, days: i64, k: Option<i64>) -> Result<FairnessAudit> {
        self.fairness_audit_of(days, k, AUDIT_APPOINTMENTS).await
    }

    /// The audit over at most the newest `most` appointments of the period, saying when there were more.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
    )]
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "RCA-CONV-4: every figure here counts appointments among at most AUDIT_APPOINTMENTS rows held in memory, and the lead time is a span of seconds under 6.4e11, all far below 2^53"
    )]
    #[expect(
        clippy::float_arithmetic,
        reason = "RCA-FLT-2: means over groups that each hold at least one appointment, so no divisor is zero"
    )]
    pub async fn fairness_audit_of(
        &self,
        days: i64,
        k: Option<i64>,
        most: i64,
    ) -> Result<FairnessAudit> {
        let k = k.unwrap_or(0).max(AnalyticsService::minimum_k()?);
        let days = in_range("days", days, 1, 1825)?;
        let days_bound =
            i32::try_from(days).map_err(|_| Error::validation("days must be from 1 to 1825"))?;
        let tz = crate::inbound::messages::timezone()?;
        let rows = self
            .db
            .all(Stmt::new("SELECT a.status, a.start_datetime, a.created_at, d.age_band, \
                   CASE WHEN d.deprivation_scale = $3 THEN d.deprivation_quintile::text ELSE 'unknown' END AS q, COALESCE(cp.preferred_language, 'unknown') AS lang, \
                   (SELECT count(*) FROM appointments p WHERE p.person_id = a.person_id AND p.id <> a.id AND p.deleted_at IS NULL \
                      AND p.start_datetime < a.start_datetime AND p.status = 'no_show')::bigint AS missed, \
                   (SELECT count(*) FROM appointments p WHERE p.person_id = a.person_id AND p.id <> a.id AND p.deleted_at IS NULL \
                      AND p.start_datetime < a.start_datetime AND p.status IN ('fulfilled','arrived'))::bigint AS attended \
                 FROM appointments a LEFT JOIN person_demographics d ON d.person_id = a.person_id AND d.bands_since <= a.start_datetime \
                 LEFT JOIN patient_communication_profiles cp ON cp.person_id = a.person_id AND cp.language_since <= a.start_datetime \
                 WHERE a.deleted_at IS NULL AND a.status IN ('fulfilled','arrived','no_show') \
                   AND a.start_datetime > now() - make_interval(days => $1::int) AND a.start_datetime < now() \
                 ORDER BY a.start_datetime DESC LIMIT $2",
                [
                    days_bound.into(),
                    crate::paging::ask_for(most).into(),
                    crate::analytics::deprivation_bands()?.into(),
                ],
            ))
.await?;
        let (rows, cut) = crate::paging::cut(rows, most);
        let w = Weights::from_env()?;
        #[derive(Default)]
        struct Acc {
            n: i64,
            predicted: f64,
            high: i64,
            missed: i64,
        }
        let mut cells: BTreeMap<(String, String), Acc> = BTreeMap::new();
        let mut all = Acc::default();
        // Pass 1: the model's probability for each past appointment, as it would have been.
        let mut scored: Vec<(f64, bool, (String, String))> = Vec::new();
        for r in &rows {
            let start: Timestamp = r.col("start_datetime")?;
            let created: Timestamp = r.col("created_at")?;
            let local = start.to_zoned_datetime(tz.clone());
            let p = compute(
                &Inputs {
                    past_missed: r.col("missed")?,
                    past_attended: r.col("attended")?,
                    lead_days: (start.duration_since(created).as_secs() as f64 / 86_400.0).max(0.0),
                    age_band: r.col("age_band")?,
                    weekday: usize::try_from(local.weekday().to_monday_zero_offset())
                        .map_err(|_| Error::internal("weekday is out of range"))?,
                    hour: u32::try_from(local.hour()).unwrap_or(0),
                },
                &w,
            )
            .probability;
            let missed = r.col::<String>("status")? == "no_show";
            scored.push((p, missed, (r.col("q")?, r.col("lang")?)));
        }
        // The call list takes the top few, not everyone above a fixed probability, so the audit asks the same
        // question: who would be in the top tenth of the period? (A tie at the cut-off is all in.)
        let mut ps: Vec<f64> = scored.iter().map(|x| x.0).collect();
        ps.sort_by(|a, b| b.total_cmp(a));
        let cutoff = ps
            .get(ps.len().div_ceil(10).checked_sub(1).unwrap_or(0))
            .copied();
        // Pass 2: accumulate by group.
        let mut unlabelled: i64 = 0;
        for (p, missed, key) in scored {
            unlabelled += i64::from(key.0 == "unknown");
            for acc in [cells.entry(key).or_default(), &mut all] {
                acc.n += 1;
                acc.predicted += p;
                acc.high += i64::from(cutoff.is_some_and(|c| p >= c));
                acc.missed += i64::from(missed);
            }
        }
        let counts: Vec<(Vec<(String, String)>, i64)> = cells
            .iter()
            .map(|((q, l), cell)| {
                (
                    vec![
                        ("deprivation_quintile".to_string(), q.clone()),
                        ("language".to_string(), l.clone()),
                    ],
                    cell.n,
                )
            })
            .collect();
        let shown = suppress(counts, k);
        let r3 = |x: f64| crate::arith::round_to(x, 3);
        let out: Vec<FairnessCell> = shown
            .into_iter()
            .zip(cells.iter())
            .map(|(c, (key, a))| {
                let key = key.clone();
                if c.suppressed {
                    FairnessCell {
                        deprivation_quintile: key.0,
                        language: key.1,
                        appointments: None,
                        mean_predicted: None,
                        observed_no_show_rate: None,
                        calibration_gap: None,
                        share_in_top_tenth: None,
                        suppressed: true,
                    }
                } else {
                    let observed = a.missed as f64 / a.n as f64;
                    let predicted = a.predicted / a.n as f64;
                    FairnessCell {
                        deprivation_quintile: key.0,
                        language: key.1,
                        appointments: Some(a.n),
                        mean_predicted: Some(r3(predicted)),
                        observed_no_show_rate: Some(r3(observed)),
                        calibration_gap: Some(r3(predicted - observed)),
                        share_in_top_tenth: Some(r3(a.high as f64 / a.n as f64)),
                        suppressed: false,
                    }
                }
            })
            .collect();
        Ok(FairnessAudit {
            model_version: w.version()?,
            days,
            k,
            truncated: cut.truncated,
            top_tenth_cutoff: cutoff.filter(|_| all.n >= k).map(r3),
            overall: (all.n >= k).then(|| FairnessOverall {
                appointments: all.n,
                mean_predicted: r3(all.predicted / all.n as f64),
                observed_no_show_rate: r3(all.missed as f64 / all.n as f64),
                share_in_top_tenth: r3(all.high as f64 / all.n as f64),
            }),
            unlabelled_share: (all.n >= k)
                .then(|| crate::arith::round_to(unlabelled as f64 / all.n as f64, 1)),
            cells: out,
            how_to_read: "unlabelled_share is the part of the visits whose patient had no known quintile at the time: the larger it is, the less this says about any group. calibration_gap is mean predicted minus observed no-show rate. A group with a much larger share in the top tenth than its observed rate supports, or a large gap of either sign, is a reason to reject the model or change its weights. Support only: this model never removes or reorders a slot.".into(),
        })
    }

    /// A plain description of the model for a reviewer, with the live weights.
    pub fn model_card() -> Result<ModelCard> {
        let medium = medium_threshold()?;
        let words = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        Ok(ModelCard {
            model_version: Weights::from_env()?.version()?,
            kind: "transparent weighted sum (not trained, not a black box)".into(),
            purpose: "to tell staff which upcoming appointments may need a supportive phone call; it never changes a booking".into(),
            factors: words(&["past completed visits missed (shrunk towards the base rate)", "lead time", "age band (zero by default: not an input unless a fairness reviewer justifies it)", "day of week and part of day (zero by default)"]),
            weights: Weights::from_env_for_card()?,
            bands: ModelBands {
                medium_above: medium,
                high: "on today's call list: the top few by probability, as many as the clinic can phone (PAS_NOSHOW_CALL_CAPACITY, default 10) among appointments in the next PAS_NOSHOW_CALL_HORIZON_DAYS (7); not a probability cut-off".into(),
            },
            percentage: "hidden from staff until the weights are calibrated on real outcomes and PAS_NOSHOW_SHOW_PERCENT=true; staff see the band word and the reasons".into(),
            never: words(&["remove, reorder away or withhold a slot", "overbook", "delay a contact", "act without a person deciding"]),
            gate: "off unless PAS_NOSHOW_SCORE=true and a named person has approved a fairness review and a clinical safety review of this version".into(),
            not_built: words(&["distance from the clinic", "clinic type", "weather or travel forecast"]),
            limits: "built from rules, not trained on this population: its numbers are estimates to prompt a conversation, not predictions to rely on".into(),
        })
    }
}

/// One group in the fairness audit. A cell under the minimum size is listed with `suppressed: true` and
/// none of the figures.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct FairnessCell {
    pub deprivation_quintile: String,
    pub language: String,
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
    pub calibration_gap: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub share_in_top_tenth: Option<f64>,
    pub suppressed: bool,
}

/// The audit over every appointment in the period.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct FairnessOverall {
    pub appointments: i64,
    pub mean_predicted: f64,
    pub observed_no_show_rate: f64,
    pub share_in_top_tenth: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct FairnessAudit {
    pub model_version: String,
    pub days: i64,
    pub k: i64,
    /// `true` when the period held more appointments than one audit reads: the figures cover its newest
    /// 50,000 only, so ask for fewer days to see the older ones.
    pub truncated: bool,
    /// The score at which the top tenth begins. `null` when there are fewer than `k` appointments, as `overall` is: of a few
    /// people it is one person's score.
    #[schema(required = true)]
    pub top_tenth_cutoff: Option<f64>,
    /// `null` when there were fewer than `k` appointments with an outcome in the period.
    #[schema(required = true)]
    pub overall: Option<FairnessOverall>,
    /// The part of the visits whose patient had no known deprivation quintile at the time, to the nearest tenth so
    /// that it gives no withheld cell away. `null` when `overall` is.
    #[schema(required = true)]
    pub unlabelled_share: Option<f64>,
    pub cells: Vec<FairnessCell>,
    pub how_to_read: String,
}

/// How the risk bands are cut.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ModelBands {
    pub medium_above: f64,
    pub high: String,
}

/// A plain description of the model for a reviewer.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ModelCard {
    pub model_version: String,
    pub kind: String,
    pub purpose: String,
    pub factors: Vec<String>,
    pub weights: WeightsCard,
    pub bands: ModelBands,
    pub percentage: String,
    pub never: Vec<String>,
    pub gate: String,
    pub not_built: Vec<String>,
    pub limits: String,
}
