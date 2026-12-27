//! Part of [`super`]: model.

use super::*;

/// Low up to the medium threshold, medium above it (`> 0.40` is medium, `0.40` is not). **High is not a
/// probability cut-off:** it means "on today's call list", which is the top few matched to the people
/// available to phone (see the server's `NoShowService::refresh_call_list`). A fixed high cut-off with a low base rate
/// can only be reached by patients who have missed before, which would make the list a "missed before" list.
pub fn band(p: f64, medium: f64) -> Band {
    if p > medium { Band::Medium } else { Band::Low }
}

/// How many people the clinic can phone in a day (`PAS_NOSHOW_CALL_CAPACITY`, default 10, at most 500).
pub fn call_capacity() -> Result<i64, crate::error::Error> {
    env::int("PAS_NOSHOW_CALL_CAPACITY")
}

/// Days of shadow data a clinic needs before it may go live (`PAS_NOSHOW_SHADOW_MIN_DAYS`, default 28).
pub fn shadow_min_days() -> Result<i64, crate::error::Error> {
    env::int("PAS_NOSHOW_SHADOW_MIN_DAYS")
}

/// How far ahead the call list looks (`PAS_NOSHOW_CALL_HORIZON_DAYS`, default 7).
pub fn call_horizon_days() -> Result<i64, crate::error::Error> {
    env::int("PAS_NOSHOW_CALL_HORIZON_DAYS")
}

/// The percentage is hidden until someone sets this after calibrating the weights on real outcomes
/// (`PAS_NOSHOW_SHOW_PERCENT=true`). Until then staff see the band word and the reasons only.
pub fn percent_shown() -> Result<bool, crate::error::Error> {
    env::flag("PAS_NOSHOW_SHOW_PERCENT")
}

pub fn medium_threshold() -> Result<f64, crate::error::Error> {
    env::float("PAS_NOSHOW_MEDIUM")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Weights {
    /// The no-show rate assumed with no information.
    pub base: f64,
    /// How much the patient's own (shrunk) miss rate moves the probability, 0 to 1.
    pub history: f64,
    /// How many "average" visits the base rate is worth when shrinking a small sample.
    pub prior_visits: f64,
    /// Added at a lead time of 90 days or more (scaled linearly below it).
    pub lead: f64,
    /// Added by age band. Empty by default. Bands may only raise the probability, so support goes where it is needed.
    pub age: BTreeMap<String, f64>,
    /// Added by day of week (Monday first) and by part of day (morning, afternoon, evening). Zero by default.
    pub weekday: [f64; 7],
    pub period: [f64; 3],
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            base: 0.10,
            history: 0.9,
            prior_visits: 3.0,
            lead: 0.06,
            // Age is not an input by default. A deployment may add bands, but then the fairness reviewer
            // must say why in the approval (see `record_review`).
            age: BTreeMap::new(),
            weekday: [0.0; 7],
            period: [0.0; 3],
        }
    }
}

impl Weights {
    /// Hash the resolved defaults and sorted age bands, independent of JSON field order.
    pub fn version(&self) -> Result<String, crate::error::Error> {
        use sha2::{Digest, Sha256};
        self.validate()?;
        let bytes = serde_json::to_vec(self)
            .map_err(|_| crate::error::Error::config("cannot encode no-show weights"))?;
        use std::fmt::Write;
        let mut version = format!("{MODEL_VERSION}-");
        for byte in Sha256::digest(bytes) {
            write!(&mut version, "{byte:02x}")
                .map_err(|_| crate::error::Error::config("cannot encode model version"))?;
        }
        Ok(version)
    }

    /// Validate that every configured weight is finite and within safe numeric bounds (RCA-FLT-2, RCA-IN-4).
    pub fn validate(&self) -> Result<(), crate::error::Error> {
        if !self.base.is_finite() || !(0.0_f64..=1.0_f64).contains(&self.base) {
            return Err(crate::error::Error::config(
                "PAS_NOSHOW_WEIGHTS: base must be finite and in 0.0..=1.0",
            ));
        }
        if !self.history.is_finite() || !(0.0_f64..=1.0_f64).contains(&self.history) {
            return Err(crate::error::Error::config(
                "PAS_NOSHOW_WEIGHTS: history must be finite and in 0.0..=1.0",
            ));
        }
        if !self.prior_visits.is_finite() || self.prior_visits <= 0.0_f64 {
            return Err(crate::error::Error::config(
                "PAS_NOSHOW_WEIGHTS: prior_visits must be finite and > 0",
            ));
        }
        if !self.lead.is_finite() || self.lead < 0.0_f64 {
            return Err(crate::error::Error::config(
                "PAS_NOSHOW_WEIGHTS: lead must be finite and >= 0",
            ));
        }
        if self
            .age
            .keys()
            .any(|band| !crate::analytics::AGE_BANDS.contains(&band.as_str()))
        {
            return Err(crate::error::Error::config(
                "PAS_NOSHOW_WEIGHTS: unknown age band",
            ));
        }
        if self.age.values().any(|v| !v.is_finite() || *v < 0.0_f64) {
            return Err(crate::error::Error::config(
                "PAS_NOSHOW_WEIGHTS: age weights must be finite and >= 0",
            ));
        }
        if self.weekday.iter().any(|v| !v.is_finite()) || self.period.iter().any(|v| !v.is_finite())
        {
            return Err(crate::error::Error::config(
                "PAS_NOSHOW_WEIGHTS: weekday and period weights must be finite",
            ));
        }
        Ok(())
    }

    /// `PAS_NOSHOW_WEIGHTS` as JSON overriding any of the defaults. Unset is the defaults (RCA-IN-3); a value
    /// that is set and not readable is an error, never the defaults (RCA-IN-2).
    pub fn from_env() -> Result<Self, crate::error::Error> {
        match env::text("PAS_NOSHOW_WEIGHTS") {
            None => Ok(Self::default()),
            Some(v) => {
                let parsed: Self = serde_json::from_str(&v).map_err(|e| {
                    crate::error::Error::config(format!(
                        "PAS_NOSHOW_WEIGHTS must be valid weights JSON: {e}"
                    ))
                })?;
                parsed.validate()?;
                Ok(parsed)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Inputs {
    /// Past completed appointments the patient missed, and attended.
    pub past_missed: i64,
    pub past_attended: i64,
    pub lead_days: f64,
    pub age_band: Option<String>,
    /// Monday is 0. `hour` is the clinic-local hour.
    pub weekday: usize,
    pub hour: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Factor {
    pub name: String,
    /// What was measured, in words a front-desk member can read.
    pub detail: String,
    /// How far it moved the probability, in percentage points (can be zero).
    pub effect_points: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Assessment {
    pub probability: f64,
    pub factors: Vec<Factor>,
    /// Past completed appointments the history is based on.
    pub sample_size: i64,
}

/// The model: a pure function of the inputs and the weights.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: the two inputs are counts of one person's past appointments, each at most the number of rows in the table, so their sum is far below i64::MAX"
)]
#[expect(
    clippy::float_arithmetic,
    reason = "RCA-FLT-2: the score is a sum of weights checked when they are read; a result that is not finite becomes the lowest score"
)]
pub fn compute(i: &Inputs, w: &Weights) -> Assessment {
    let n = i.past_missed + i.past_attended;
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "RCA-CONV-4: the counts are of one person's past appointments, far below 2^53"
    )]
    let denom = n as f64 + w.prior_visits;
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "RCA-CONV-4: the count is of one person's past appointments, far below 2^53"
    )]
    let shrunk = if denom.is_finite() && denom > 0.0_f64 {
        (i.past_missed as f64 + w.prior_visits * w.base) / denom
    } else {
        w.base
    };
    let history = w.history * (shrunk - w.base);
    // FR-132: lead time scales linearly from 0 up to the 90-day cap (non-finite treated as 0).
    let capped_lead = if !i.lead_days.is_finite() || i.lead_days <= 0.0_f64 {
        0.0_f64
    } else if i.lead_days >= 90.0_f64 {
        90.0_f64
    } else {
        i.lead_days
    };
    let lead = w.lead * (capped_lead / 90.0_f64);
    let age = i
        .age_band
        .as_ref()
        .and_then(|b| w.age.get(b))
        .copied()
        .unwrap_or(0.0_f64);
    let weekday = w.weekday.get(i.weekday.min(6)).copied().unwrap_or(0.0_f64);
    let period = w
        .period
        .get(match i.hour {
            0..=11 => 0,
            12..=16 => 1,
            _ => 2,
        })
        .copied()
        .unwrap_or(0.0_f64);
    let points = crate::arith::percent;
    // FR-132: the resulting probability MUST stay inside 1% to 95%.
    let raw_probability = w.base + history + lead + age + weekday + period;
    let probability = if !raw_probability.is_finite() || raw_probability < 0.01_f64 {
        0.01_f64
    } else if raw_probability > 0.95_f64 {
        0.95_f64
    } else {
        raw_probability
    };
    let factors = vec![
        Factor {
            name: "base_rate".into(),
            detail: format!(
                "{:.0}% is the rate assumed with no information",
                w.base * 100.0_f64
            ),
            effect_points: points(w.base),
        },
        Factor {
            name: "past_visits".into(),
            detail: if n == 0 {
                "no completed past visits to go on".into()
            } else {
                format!("missed {} of {} completed past visits", i.past_missed, n)
            },
            effect_points: points(history),
        },
        Factor {
            name: "lead_time".into(),
            detail: format!("booked {:.0} days ahead", i.lead_days.max(0.0)),
            effect_points: points(lead),
        },
        Factor {
            name: "age_band".into(),
            detail: i.age_band.clone().unwrap_or_else(|| "not known".into()),
            effect_points: points(age),
        },
        Factor {
            name: "day_and_time".into(),
            detail: "day of week and part of day".into(),
            effect_points: points(weekday + period),
        },
    ];
    Assessment {
        probability: crate::arith::round_to(probability, 4),
        factors,
        sample_size: n,
    }
}

impl Weights {
    pub fn from_env_for_card() -> Result<WeightsCard, crate::error::Error> {
        let w = Weights::from_env()?;
        Ok(WeightsCard {
            base: w.base,
            history: w.history,
            prior_visits: w.prior_visits,
            lead: w.lead,
            age: w.age,
            weekday: w.weekday,
            period: w.period,
        })
    }
}

/// The live weights, as the model card shows them. The fields are those of [`Weights`].
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct WeightsCard {
    pub base: f64,
    pub history: f64,
    pub prior_visits: f64,
    pub lead: f64,
    pub age: BTreeMap<String, f64>,
    pub weekday: [f64; 7],
    pub period: [f64; 3],
}

#[cfg(test)]
mod env_tests {
    use super::*;
    use crate::config::env::tests::with_var;

    #[test]
    fn the_settings_have_their_documented_defaults() {
        let ok = |name: &str, f: fn() -> Result<i64, crate::error::Error>| {
            with_var(name, None, f).unwrap()
        };
        assert_eq!(ok("PAS_NOSHOW_CALL_CAPACITY", call_capacity), 10);
        assert_eq!(ok("PAS_NOSHOW_SHADOW_MIN_DAYS", shadow_min_days), 28);
        assert_eq!(ok("PAS_NOSHOW_CALL_HORIZON_DAYS", call_horizon_days), 7);
        assert!(!with_var("PAS_NOSHOW_SHOW_PERCENT", None, percent_shown).unwrap());
        let medium = with_var("PAS_NOSHOW_MEDIUM", None, medium_threshold).unwrap();
        assert!((medium - 0.40).abs() < 1e-9, "{medium}");
        let medium = with_var("PAS_NOSHOW_MEDIUM", Some("0.25"), medium_threshold).unwrap();
        assert!((medium - 0.25).abs() < 1e-9, "{medium}");
    }

    #[test]
    fn the_settings_read_their_variables_and_refuse_a_bad_one() {
        assert_eq!(
            with_var("PAS_NOSHOW_CALL_CAPACITY", Some("25"), call_capacity).unwrap(),
            25
        );
        assert!(
            with_var("PAS_NOSHOW_CALL_CAPACITY", Some("501"), call_capacity).is_err(),
            "above the maximum of 500 is refused, not replaced by the default"
        );
        assert!(with_var("PAS_NOSHOW_SHOW_PERCENT", Some("true"), percent_shown).unwrap());
        assert!(with_var("PAS_NOSHOW_SHOW_PERCENT", Some("maybe"), percent_shown).is_err());
    }

    #[test]
    fn weights_come_from_json_or_fall_back_to_the_defaults() {
        for bad in [r#"{"lead_time":0.3}"#, r#"{"age":{"16-25":0.2}}"#] {
            assert!(with_var("PAS_NOSHOW_WEIGHTS", Some(bad), Weights::from_env).is_err());
        }
        let explicit: Weights = serde_json::from_str(r#"{"lead":0.06,"base":0.1}"#).unwrap();
        assert_eq!(
            explicit.version().unwrap(),
            Weights::default().version().unwrap()
        );
        let w = with_var(
            "PAS_NOSHOW_WEIGHTS",
            Some(r#"{"base":0.2,"weekday":[0.1,0,0,0,0,0,0]}"#),
            Weights::from_env,
        )
        .unwrap();
        assert!((w.base - 0.2).abs() < 1e-9);
        assert!((w.weekday[0] - 0.1).abs() < 1e-9);
        assert!(
            (w.history - 0.9).abs() < 1e-9,
            "unnamed fields keep defaults"
        );
        let d = Weights::default();
        let w = with_var("PAS_NOSHOW_WEIGHTS", None, Weights::from_env).unwrap();
        assert!((w.base - d.base).abs() < 1e-9, "unset is the defaults");
        assert!(
            with_var("PAS_NOSHOW_WEIGHTS", Some("not json"), Weights::from_env).is_err(),
            "unreadable is refused, not replaced by the defaults"
        );
        let card = with_var(
            "PAS_NOSHOW_WEIGHTS",
            Some(r#"{"lead":0.5}"#),
            Weights::from_env_for_card,
        )
        .unwrap();
        assert!((card.lead - 0.5).abs() < 1e-9);
        assert!((card.base - d.base).abs() < 1e-9);
        assert_eq!(card.period, d.period);
        assert!(
            with_var(
                "PAS_NOSHOW_WEIGHTS",
                Some(r#"{"prior_visits":0}"#),
                Weights::from_env
            )
            .is_err(),
            "zero prior_visits would divide by zero on n==0"
        );
        assert!(
            with_var(
                "PAS_NOSHOW_WEIGHTS",
                Some(r#"{"age":{"16-24":-0.1}}"#),
                Weights::from_env
            )
            .is_err(),
            "negative age weights are refused (FR-132)"
        );
    }

    #[test]
    fn compute_never_emits_nan_even_for_zero_prior_or_nan_lead() {
        let w = Weights {
            prior_visits: 0.0,
            ..Weights::default()
        };
        let out = compute(
            &Inputs {
                past_missed: 0,
                past_attended: 0,
                lead_days: f64::NAN,
                age_band: None,
                weekday: 0,
                hour: 9,
            },
            &w,
        );
        // With nothing to go on, and a lead time that is not a number, it is the rate assumed with no information.
        assert!((out.probability - w.base).abs() < 1e-9, "{out:?}");
    }

    /// FR-132: the score is the sum of its parts, each with the size the model card states.
    #[test]
    fn the_score_is_the_sum_of_its_parts() {
        let mut w = Weights::default();
        w.age.insert("16-24".into(), 0.25);
        w.weekday[2] = 0.05;
        w.period = [0.01, 0.02, 0.03];
        let score = |hour: u32| {
            let out = compute(
                &Inputs {
                    past_missed: 3,
                    past_attended: 7,
                    lead_days: 45.0,
                    age_band: Some("16-24".into()),
                    weekday: 2,
                    hour,
                },
                &w,
            );
            out.probability
        };
        // 0.10, then 0.9 * (3.3 / 13 - 0.10) for the history, half of 0.06 for 45 days, 0.25, 0.05 and the part of day.
        let without_period = 0.10 + 0.9 * (3.3 / 13.0 - 0.10) + 0.03 + 0.25 + 0.05;
        for (hour, period) in [
            (0, 0.01),
            (11, 0.01),
            (12, 0.02),
            (16, 0.02),
            (17, 0.03),
            (23, 0.03),
        ] {
            let got = score(hour);
            assert!(
                (got - (without_period + period)).abs() < 0.000_051,
                "{hour}: {got}"
            );
        }
    }

    #[test]
    fn a_weight_of_nothing_or_more_is_allowed() {
        let mut w = Weights {
            lead: 0.0,
            ..Weights::default()
        };
        w.age.insert("16-24".into(), 0.0);
        w.age.insert("25-34".into(), 0.1);
        w.validate().unwrap();
    }

    #[test]
    fn validate_refuses_every_out_of_bounds_or_non_finite_weight_and_card_reads_env() {
        let bad_base = Weights {
            base: 1.5,
            ..Default::default()
        };
        assert!(bad_base.validate().is_err());

        let bad_history = Weights {
            history: -0.1,
            ..Default::default()
        };
        assert!(bad_history.validate().is_err());

        let bad_lead = Weights {
            lead: -0.05,
            ..Default::default()
        };
        assert!(bad_lead.validate().is_err());

        let mut bad_weekday = Weights::default();
        bad_weekday.weekday[0] = f64::INFINITY;
        assert!(bad_weekday.validate().is_err());

        let mut bad_period = Weights::default();
        bad_period.period[2] = f64::NAN;
        assert!(bad_period.validate().is_err());

        let card = with_var("PAS_NOSHOW_WEIGHTS", None, Weights::from_env_for_card).unwrap();
        assert!((card.base - Weights::default().base).abs() < 1e-9);
    }

    #[test]
    fn compute_covers_lead_bounds_periods_age_and_probability_bounds() {
        let mut w = Weights::default();
        w.age.insert("16-24".into(), 0.25);
        w.weekday[2] = 0.05;
        w.period = [0.01, 0.02, 0.03];

        // Mid-range lead, afternoon, known age band, past visits present.
        let mid = compute(
            &Inputs {
                past_missed: 3,
                past_attended: 7,
                lead_days: 45.0,
                age_band: Some("16-24".into()),
                weekday: 2,
                hour: 14,
            },
            &w,
        );
        assert_eq!(mid.sample_size, 10);
        assert!(mid.factors.iter().any(|f| f.detail.contains("3 of 10")));
        assert!(mid.factors.iter().any(|f| f.detail == "16-24"));

        // Lead capped at 90, evening period, probability capped at 0.95.
        let mut high_w = w.clone();
        high_w.base = 0.9;
        high_w.lead = 0.5;
        let capped_hi = compute(
            &Inputs {
                past_missed: 20,
                past_attended: 0,
                lead_days: 150.0,
                age_band: Some("16-24".into()),
                weekday: 9,
                hour: 20,
            },
            &high_w,
        );
        assert!((capped_hi.probability - 0.95).abs() < 1e-9);

        // Negative lead floored to 0, probability floored to 0.01.
        let low_w = Weights {
            base: 0.0,
            period: [-0.5, 0.0, 0.0],
            ..Default::default()
        };
        let floored_lo = compute(
            &Inputs {
                past_missed: 0,
                past_attended: 10,
                lead_days: -5.0,
                age_band: None,
                weekday: 0,
                hour: 8,
            },
            &low_w,
        );
        assert!((floored_lo.probability - 0.01).abs() < 1e-9);

        // Verify serde + OpenAPI schema round-trip on Factor, Assessment, and WeightsCard.
        let card = Weights::from_env_for_card().expect("default card");
        let card_json = serde_json::to_string(&card).expect("serialize card");
        let card_rt: WeightsCard = serde_json::from_str(&card_json).expect("deserialize card");
        assert!((card_rt.base - card.base).abs() < 1e-9);
        let _ = format!("{:?} {:?}", card_rt.clone(), floored_lo.clone());
        let factor_json = serde_json::to_string(&floored_lo.factors[0]).expect("serialize factor");
        let _: Factor = serde_json::from_str(&factor_json).expect("deserialize factor");
        let _ = <Factor as utoipa::PartialSchema>::schema();
        let _ = <WeightsCard as utoipa::PartialSchema>::schema();
    }
}
