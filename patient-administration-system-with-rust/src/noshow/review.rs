//! Part of [`super`]: review.

use super::*;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt, Transact};

crate::string_enum! {
    /// What a no-show model review looks at, as `noshow_reviews.kind` stores it (QUAL-28).
    pub enum ReviewKind {
        Fairness = "fairness",
        ClinicalSafety = "clinical_safety",
    }
}

crate::string_enum! {
    /// What a reviewer decided, as `noshow_reviews.outcome` stores it. A rejection switches the score off at once.
    pub enum ReviewOutcome {
        Approved = "approved",
        Rejected = "rejected",
    }
}

impl NoShowService {
    pub(super) async fn latest_review(
        &self,
        kind: ReviewKind,
        valid_days: i64,
        version: &str,
    ) -> Result<Option<String>> {
        Ok(self
            .db
            .one(Stmt::new("SELECT outcome, reviewed_at > now() - make_interval(days => $3::int) AS fresh FROM noshow_reviews \
                 WHERE kind = $1 AND model_version = $2 ORDER BY reviewed_at DESC LIMIT 1",
                [kind.as_str().into(), version.into(), crate::arith::narrow::<i32, _>("valid_days", valid_days)?.into()],
            ))
.await?
            .map(|r| {
                let outcome: String = r.col("outcome")?;
                let fresh: bool = r.col("fresh")?;
                Ok::<_, Error>(
                    (outcome == ReviewOutcome::Approved.as_str() && fresh).then_some(outcome),
                )
            })
            .transpose()?
            .flatten())
    }

    pub async fn status(&self) -> Result<Status> {
        let weights = Weights::from_env()?;
        let version = weights.version()?;
        let switched_on = Self::switched_on()?;
        let fairness = self
            .latest_review(ReviewKind::Fairness, FAIRNESS_VALID_DAYS, &version)
            .await?
            .is_some();
        let safety = self
            .latest_review(ReviewKind::ClinicalSafety, SAFETY_VALID_DAYS, &version)
            .await?
            .is_some();
        let active = switched_on && fairness && safety;
        let reason = (!active).then(|| {
            let mut missing = Vec::new();
            if !switched_on {
                missing.push("PAS_NOSHOW_SCORE is not true".to_string());
            }
            if !fairness {
                missing.push(format!(
                    "no current approved fairness review (valid {FAIRNESS_VALID_DAYS} days)"
                ));
            }
            if !safety {
                missing.push(format!(
                    "no current approved clinical safety review (valid {SAFETY_VALID_DAYS} days)"
                ));
            }
            missing.join("; ")
        });
        Ok(Status {
            model_version: version,
            switched_on,
            fairness_approved: fairness,
            clinical_safety_approved: safety,
            active,
            reason,
            medium_threshold: medium_threshold()?,
            call_capacity: call_capacity()?,
            call_horizon_days: call_horizon_days()?,
            percentage_shown: percent_shown()?,
            age_in_use: weights.age.values().any(|v| *v != 0.0_f64),
        })
    }

    pub(super) async fn require_active(&self) -> Result<String> {
        let s = self.status().await?;
        if s.active {
            Ok(s.model_version)
        } else {
            Err(Error::conflict(format!(
                "the no-show probability is switched off: {}",
                s.reason.unwrap_or_else(|| "no reason recorded".to_string())
            )))
        }
    }

    /// Record a person's review of this model version. An approval needs notes saying what was looked at.
    pub async fn record_review(
        &self,
        kind: &str,
        reviewer: &str,
        outcome: &str,
        notes: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        let kind: ReviewKind = kind
            .parse()
            .map_err(|_| Error::validation("kind must be fairness or clinical_safety"))?;
        let outcome: ReviewOutcome = outcome
            .parse()
            .map_err(|_| Error::validation("outcome must be approved or rejected"))?;
        let approved = outcome == ReviewOutcome::Approved;
        let notes = notes.trim();
        let reviewer = crate::validation::named_person(
            reviewer,
            "a review is made by a named person (reviewer)",
        )?;
        if approved && notes.chars().count() < 40 {
            return Err(Error::validation(
                "an approval needs notes (at least 40 characters) saying what was looked at and why it is acceptable",
            ));
        }
        let weights = Weights::from_env()?;
        let version = weights.version()?;
        if approved
            && kind == ReviewKind::Fairness
            && weights.age.values().any(|v| *v != 0.0_f64)
            && !notes
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w == "age" || w == "ages" || w == "aged")
        {
            return Err(Error::validation(
                "age bands carry weight in this configuration: a fairness approval must say why using age is justified (the notes must discuss age)",
            ));
        }
        if notes.is_empty() || notes.chars().count() > 1000 {
            return Err(Error::validation("notes must be 1 to 1000 characters"));
        }
        let id = Uuid::new_v4();
        let txn = self.db.begin_txn().await?;
        txn.run(Stmt::new(
            "INSERT INTO noshow_reviews (id, kind, reviewer, outcome, notes, model_version) VALUES ($1,$2,$3,$4,$5,$6)",
            [
                id.into(),
                kind.as_str().into(),
                reviewer.into(),
                outcome.as_str().into(),
                notes.into(),
                version.clone().into(),
            ],
        ))
        .await?;
        AuditLogRepository::log_with(
            &txn,
            "noshow_model",
            Uuid::new_v5(&Uuid::NAMESPACE_OID, version.as_bytes()),
            &format!("review_{outcome}"),
            None,
            Some(serde_json::json!({ "kind": kind, "reviewer": reviewer })),
            Some(kind.as_str()),
            None,
            ctx,
        )
        .await?;
        txn.commit().await.map_err(Error::Database)
    }
}
