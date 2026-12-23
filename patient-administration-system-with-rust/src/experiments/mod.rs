//! Wording experiments (CAS-7).
//!
//! An experiment compares two or more wordings of one message (for example the second reminder). Each
//! variant is a complete template group, so a patient always gets a message in their language. The rules:
//!
//! - **Deterministic.** An appointment's variant is a function of the experiment and the appointment ids
//!   only ([`pick`]); it is assigned once and recorded, so asking again gives the same answer and the result
//!   can be read out later. Nothing about the patient (their deprivation, language, history, a risk guess)
//!   takes part in who gets which wording.
//! - **Wording only.** An experiment never changes who is contacted, when, how often, or what slot they are
//!   offered (NFR-11).
//! - **A read-out that protects people.** Results are split by deprivation quintile and language, with the
//!   analytics feed's rules: no identifier, small cells withheld, `k` never below the configured minimum.
//! - **Mind the words.** Wording about "the cost to the health service" of a missed appointment can read as blame. Review
//!   every variant with that in mind (`governance/messaging-rules.md`).

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use jiff::Timestamp;
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::analytics::{AnalyticsService, suppress};
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::repositories::letter::LetterRepository;
use crate::{Error, Result};

/// The variant for an appointment: the first eight bytes of SHA-256 over the two ids, modulo the number of
/// variants. A function of the ids and nothing else.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "RCA-CONV-1: `variants` is the number of variants of one experiment, a handful, so it fits a u64, and the remainder is below it, so it fits a usize"
)]
pub fn pick(experiment: Uuid, appointment: Uuid, variants: usize) -> usize {
    let mut h = Sha256::new();
    h.update(experiment.as_bytes());
    h.update(appointment.as_bytes());
    let d = h.finalize();
    // The first eight bytes, big-endian.
    let n = d
        .iter()
        .take(8)
        .fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
    // RCA-DECL-1: the divisor is at least 1, so the remainder always exists.
    n.checked_rem(variants.max(1) as u64).unwrap_or(0) as usize
}

/// The template group to send for this appointment: that of the variant it was assigned, also after the experiment was
/// stopped (FR-129), or of a variant of the experiment running now, or `template_name` itself. A patient who refused
/// experiments always gets `template_name`. Assigns (and records) on first use.
pub async fn resolve_name<C: Conn>(
    conn: &C,
    appointment_id: Uuid,
    template_name: &str,
) -> Result<String> {
    // Already assigned: the same wording as before, unless that wording has been switched off since.
    let assigned = conn
        .one(Stmt::new(
            "SELECT v.template_name FROM message_experiment_assignments a \
               JOIN message_experiments e ON e.id = a.experiment_id AND e.template_name = $1 \
               JOIN message_experiment_variants v ON v.experiment_id = a.experiment_id AND v.variant = a.variant \
             WHERE a.appointment_id = $2 \
               AND EXISTS (SELECT 1 FROM letter_templates t WHERE t.name = v.template_name AND t.active) \
             ORDER BY e.started_at DESC, e.id LIMIT 1",
            [template_name.into(), appointment_id.into()],
        ))
        .await?;
    let running = conn
        .one(Stmt::new(
            "SELECT id FROM message_experiments WHERE template_name = $1 AND stopped_at IS NULL",
            [template_name.into()],
        ))
        .await?;
    if assigned.is_none() && running.is_none() {
        return Ok(template_name.to_string());
    }
    // A patient who refused wording experiments gets the usual wording and is not assigned, even if they
    // were before they refused (TSC-11).
    if let Some(row) = conn
        .one(Stmt::new(
            "SELECT person_id FROM appointments WHERE id = $1",
            [appointment_id.into()],
        ))
        .await?
        && crate::communication::consent::refuses_kind(
            conn,
            row.col("person_id")?,
            None,
            crate::models::communication::OptionalKind::Experiment,
        )
        .await?
    {
        return Ok(template_name.to_string());
    }
    if let Some(r) = assigned {
        return r.col("template_name");
    }
    let Some(exp) = running else {
        return Ok(template_name.to_string());
    };
    let exp_id: Uuid = exp.col("id")?;
    let variants = conn
        .all(Stmt::new("SELECT variant, template_name FROM message_experiment_variants WHERE experiment_id = $1 ORDER BY variant",
            [exp_id.into()],
        ))
.await?;
    let Some(chosen) = variants.get(pick(exp_id, appointment_id, variants.len())) else {
        return Ok(template_name.to_string());
    };
    let variant: String = chosen.col("variant")?;
    let name: String = chosen.col("template_name")?;
    conn.run(Stmt::new("INSERT INTO message_experiment_assignments (experiment_id, appointment_id, variant) VALUES ($1,$2,$3) \
         ON CONFLICT DO NOTHING",
        [exp_id.into(), appointment_id.into(), variant.into()],
    ))
.await?;
    Ok(name)
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Experiment {
    pub id: Uuid,
    pub template_name: String,
    pub variants: Vec<(String, String)>,
    pub started_by: String,
    pub started_at: Timestamp,
    #[schema(required = true)]
    pub stopped_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ReadoutCell {
    pub variant: String,
    pub deprivation_quintile: String,
    pub language: String,
    #[schema(required = true)]
    pub assigned: Option<i64>,
    #[schema(required = true)]
    pub confirmed: Option<i64>,
    #[schema(required = true)]
    pub attended: Option<i64>,
    #[schema(required = true)]
    pub did_not_attend: Option<i64>,
    /// attended / (attended + did not attend), to three places, over appointments whose outcome is known.
    #[schema(required = true)]
    pub attendance_rate: Option<f64>,
    pub suppressed: bool,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Readout {
    pub experiment_id: Uuid,
    pub k: i64,
    /// `None` when it is itself a group under `k` (FR-90).
    #[schema(required = true)]
    pub total_assigned: Option<i64>,
    pub suppressed_cells: usize,
    pub cells: Vec<ReadoutCell>,
}

pub struct ExperimentService {
    db: Pool,
}

impl ExperimentService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }

    /// Start an experiment on `template_name`. Needs two to eight variants, each an existing, complete
    /// template group (every required language active); at most one live experiment per message.
    pub async fn start(
        &self,
        template_name: &str,
        variants: Vec<(String, String)>,
        started_by: &str,
        ctx: &UserContext,
    ) -> Result<Uuid> {
        let template_name = template_name.trim();
        if template_name.is_empty() {
            return Err(Error::validation("template_name is required"));
        }
        let started_by =
            crate::validation::named_person(started_by, "started_by (a named person) is required")?
                .to_string();
        if !(2..=8).contains(&variants.len()) {
            return Err(Error::validation(
                "an experiment compares two to eight variants",
            ));
        }
        let mut keys: Vec<&str> = variants.iter().map(|(k, _)| k.as_str()).collect();
        keys.sort();
        keys.dedup();
        if keys.len() != variants.len()
            || keys
                .iter()
                .any(|k| k.len() != 1 || !k.chars().all(|c| c.is_ascii_uppercase()))
        {
            return Err(Error::validation(
                "variants are named A, B, C, ... once each",
            ));
        }
        let required = crate::communication::templates::required_locales();
        for (_, group) in &variants {
            let active = LetterRepository::list_active_by_name(&self.db, group).await?;
            let locales: Vec<String> = active.iter().map(|t| t.locale.clone()).collect();
            if active.is_empty()
                || !crate::communication::templates::missing(&required, &locales).is_empty()
            {
                return Err(Error::validation(format!(
                    "variant group {group:?} is missing or lacks an active version in every required language ({})",
                    required.join(", ")
                )));
            }
        }
        let id = Uuid::new_v4();
        let (name, ctx) = (template_name.to_string(), ctx.clone());
        self.db
            .in_txn::<_, ()>(|txn| {
                Box::pin(async move {
                    let made = txn
                        .run(Stmt::new("INSERT INTO message_experiments (id, template_name, started_by) VALUES ($1,$2,$3)",
                            [id.into(), name.clone().into(), started_by.clone().into()],
                        ))
                        .await;
                    if let Err(e) = made {
                        return Err(if crate::db::sql::is_unique_violation(&e) {
                            Error::conflict("that message already has a running experiment; stop it first")
                        } else {
                            e
                        });
                    }
                    for (k, g) in &variants {
                        txn.run(Stmt::new("INSERT INTO message_experiment_variants (experiment_id, variant, template_name) VALUES ($1,$2,$3)",
                            [id.into(), k.clone().into(), g.clone().into()],
                        ))
.await?;
                    }
                    AuditLogRepository::log(
                        txn,
                        "message_experiment",
                        id,
                        "started",
                        None,
                        Some(serde_json::json!({ "template_name": name, "variants": variants.len(), "started_by": started_by })),
                        &ctx,
                    )
                    .await?;
                    Ok(())
                })
            })
.await?;
        Ok(id)
    }

    /// Stop an experiment: new appointments get the ordinary wording again; those already assigned keep
    /// theirs (their later steps must not change wording mid-way) and the read-out stays available.
    pub async fn stop(&self, id: Uuid, stopped_by: &str, ctx: &UserContext) -> Result<()> {
        let by = crate::validation::named_person(
            stopped_by,
            "stopping is done by a named person (stopped_by)",
        )?;
        let txn = self.db.begin_txn().await?;
        let r = txn
            .run(Stmt::new("UPDATE message_experiments SET stopped_at = now(), stopped_by = $2 WHERE id = $1 AND stopped_at IS NULL",
                [id.into(), by.into()],
            ))
.await?;
        if r.rows_affected() == 0 {
            return Err(Error::conflict(
                "that experiment is unknown or already stopped",
            ));
        }
        AuditLogRepository::log(
            &txn,
            "message_experiment",
            id,
            "stopped",
            None,
            Some(serde_json::json!({ "stopped_by": by })),
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok(())
    }

    /// Experiments, newest first, up to `limit`.
    pub async fn list(&self, rows: impl Into<crate::paging::Rows>) -> Result<Vec<Experiment>> {
        let rows = rows.into();
        let rows = self
            .db
            .all(Stmt::new("SELECT id, template_name, started_by, started_at, stopped_at FROM message_experiments ORDER BY started_at DESC, id DESC LIMIT $1 OFFSET $2",
                [rows.fetch()?.into(), rows.offset()?.into()],
            ))
.await?;
        let mut out = Vec::new();
        for r in rows {
            let id: Uuid = r.col("id")?;
            let vs = self
                .db
                .all(Stmt::new("SELECT variant, template_name FROM message_experiment_variants WHERE experiment_id = $1 ORDER BY variant",
                    [id.into()],
                ))
.await?;
            out.push(Experiment {
                id,
                template_name: r.col("template_name")?,
                variants: vs
                    .iter()
                    .map(|v| Ok((v.col("variant")?, v.col("template_name")?)))
                    .collect::<Result<_>>()?,
                started_by: r.col("started_by")?,
                started_at: r.col("started_at")?,
                stopped_at: r.col("stopped_at")?,
            });
        }
        Ok(out)
    }

    /// How each wording did, by deprivation quintile and language, with small cells withheld.
    pub async fn readout(&self, id: Uuid, k: Option<i64>) -> Result<Readout> {
        let exists = self
            .db
            .one(Stmt::new(
                "SELECT 1 AS ok FROM message_experiments WHERE id = $1",
                [id.into()],
            ))
            .await?;
        if exists.is_none() {
            return Err(Error::not_found(format!("experiment {id}")));
        }
        let k = k.unwrap_or(0).max(AnalyticsService::minimum_k()?);
        let rows = self
            .db
            .all(Stmt::new("SELECT x.variant, COALESCE(d.deprivation_quintile::text, 'unknown') AS q, \
                        COALESCE(cp.preferred_language, 'unknown') AS lang, count(*)::bigint AS n, \
                        count(*) FILTER (WHERE a.confirmed_at IS NOT NULL OR a.status IN ('arrived','fulfilled'))::bigint AS confirmed, \
                        count(*) FILTER (WHERE a.status IN ('arrived','fulfilled'))::bigint AS attended, \
                        count(*) FILTER (WHERE a.status = 'no_show')::bigint AS dna \
                 FROM message_experiment_assignments x JOIN appointments a ON a.id = x.appointment_id \
                 LEFT JOIN person_demographics d ON d.person_id = a.person_id \
                 LEFT JOIN patient_communication_profiles cp ON cp.person_id = a.person_id \
                 WHERE x.experiment_id = $1 GROUP BY 1, 2, 3 ORDER BY 1, 2, 3",
                [id.into()],
            ))
.await?;
        let mut data = Vec::new();
        let mut extra = Vec::new();
        let mut total: i64 = 0;
        for r in &rows {
            let variant: String = r.col("variant")?;
            let q: String = r.col("q")?;
            let lang: String = r.col("lang")?;
            let n: i64 = r.col("n")?;
            total = crate::arith::add("readout total", total, n)?;
            data.push((
                vec![
                    ("variant".to_string(), variant.clone()),
                    ("deprivation_quintile".to_string(), q.clone()),
                    ("language".to_string(), lang.clone()),
                ],
                n,
            ));
            extra.push((
                r.col::<i64>("confirmed")?,
                r.col::<i64>("attended")?,
                r.col::<i64>("dna")?,
            ));
        }
        let flags = suppress(data, k);
        let cells = flags
            .into_iter()
            .zip(extra)
            .map(|(c, (confirmed, attended, dna))| -> Result<ReadoutCell> {
                let g = |d: &str| {
                    c.dims
                        .iter()
                        .find(|(n, _)| n == d)
                        .map(|(_, v)| v.clone())
                        // RCA-DECL-1: a dimension a cell does not carry is shown blank.
                        .unwrap_or(String::new())
                };
                let resolved = crate::arith::add("readout cells", attended, dna)?;
                Ok(match c.count {
                    Some(n) => ReadoutCell {
                        variant: g("variant"),
                        deprivation_quintile: g("deprivation_quintile"),
                        language: g("language"),
                        assigned: Some(n),
                        confirmed: Some(confirmed),
                        attended: Some(attended),
                        did_not_attend: Some(dna),
                        attendance_rate: crate::arith::ratio(attended, resolved)
                            .map(|r| (r * 1000.0).round() / 1000.0),
                        suppressed: false,
                    },
                    None => ReadoutCell {
                        variant: g("variant"),
                        deprivation_quintile: g("deprivation_quintile"),
                        language: g("language"),
                        assigned: None,
                        confirmed: None,
                        attended: None,
                        did_not_attend: None,
                        attendance_rate: None,
                        suppressed: true,
                    },
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Readout {
            experiment_id: id,
            k,
            total_assigned: crate::analytics::shown_total(total, k),
            suppressed_cells: cells.iter().filter(|c| c.suppressed).count(),
            cells,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_variant_is_a_function_of_the_two_ids_only() {
        let (e, a) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(pick(e, a, 2), pick(e, a, 2));
        assert_eq!(pick(e, a, 3), pick(e, a, 3));
        assert!(pick(e, a, 1) == 0);
    }

    #[test]
    fn test_the_split_is_roughly_even() {
        let e = Uuid::new_v4();
        let mut counts = [0usize; 3];
        for _ in 0..3000 {
            counts[pick(e, Uuid::new_v4(), 3)] += 1;
        }
        for c in counts {
            assert!((850..=1150).contains(&c), "{counts:?}");
        }
    }

    #[test]
    fn test_the_same_appointment_can_land_differently_in_another_experiment() {
        let a = Uuid::new_v4();
        let differ = (0..200)
            .filter(|_| pick(Uuid::new_v4(), a, 2) != pick(Uuid::new_v4(), a, 2))
            .count();
        assert!(
            differ > 20,
            "assignment must not be tied to the appointment across experiments: {differ}"
        );
    }

    #[tokio::test]
    async fn start_rejects_blank_template_name_before_db() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = ExperimentService::new(pool);
        let err = svc
            .start(
                "   ",
                vec![("a".into(), "t1".into()), ("b".into(), "t2".into())],
                "Dr A",
                &UserContext::system(),
            )
            .await
            .expect_err("blank template_name must fail");
        assert!(matches!(err, Error::Validation(_)));
    }
}
