//! Part of [`super`]: demographics.

use super::*;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Param, Stmt, Transact};
use patient_administration_system_domain::arith::in_range;
use std::collections::{BTreeMap, BTreeSet};

/// A parsed `(country, postcode, band)` row from a deprivation lookup CSV.
type LookupRow = (String, String, i16);

/// Configured number of deprivation bands (`PAS_DEPRIVATION_BANDS`, 2 to 20, default 5).
pub fn deprivation_bands() -> Result<i16> {
    let raw = crate::config::env::int("PAS_DEPRIVATION_BANDS")?;
    Ok(crate::arith::narrow("PAS_DEPRIVATION_BANDS", raw)?)
}

fn is_band_header(col: &str) -> bool {
    col.eq_ignore_ascii_case("quintile") || col.eq_ignore_ascii_case("band")
}

/// Read the whole file before batching inserts. Two spellings of one
/// postcode (with optional country) must have the same outcome even across a batch boundary.
/// Accepts `postcode,quintile`, `postcode,band`, `country,postcode,quintile`, or
/// `country,postcode,band` (header line optional).
fn lookup_rows(csv: &str, max_band: i16) -> Result<(Vec<LookupRow>, u64)> {
    let mut codes = BTreeMap::<(String, String), Option<i16>>::new();
    let mut scoped_postcodes = BTreeSet::<String>::new();
    let mut unscoped_postcodes = BTreeSet::<String>::new();
    let mut total = 0u64;
    for (i, line) in csv.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        let parts: Vec<&str> = line.split(',').map(str::trim).collect();
        if i == 0 {
            match parts.as_slice() {
                [p, q] if p.eq_ignore_ascii_case("postcode") && is_band_header(q) => {
                    continue;
                }
                [c, p, q]
                    if c.eq_ignore_ascii_case("country")
                        && p.eq_ignore_ascii_case("postcode")
                        && is_band_header(q) =>
                {
                    continue;
                }
                _ => {}
            }
        }
        total = crate::arith::add("lookup lines", total, 1)?;
        let (country, pc, q) = match parts.as_slice() {
            [pc, q] => (String::new(), *pc, *q),
            [c, pc, q] => {
                if c.is_empty() {
                    (String::new(), *pc, *q)
                } else {
                    let Some(c) = country_key(c) else {
                        continue;
                    };
                    (c, *pc, *q)
                }
            }
            _ => continue,
        };
        let Ok(q) = q.parse::<i16>() else {
            continue;
        };
        if !(1..=max_band).contains(&q) {
            continue;
        }
        if let Some(pc) = postcode_key(pc) {
            if country.is_empty() {
                unscoped_postcodes.insert(pc.clone());
            } else {
                scoped_postcodes.insert(pc.clone());
            }
            // Once two valid rows disagree, no later repeat resolves them.
            let held = codes.entry((country, pc)).or_insert(Some(q));
            if *held != Some(q) {
                *held = None;
            }
        }
    }
    let rows = codes
        .into_iter()
        .filter_map(|((country, pc), q)| {
            // Never mix scoped and unscoped rows for the same postcode within one file.
            if scoped_postcodes.contains(&pc) && unscoped_postcodes.contains(&pc) {
                return None;
            }
            q.map(|q| (country, pc, q))
        })
        .collect();
    Ok((rows, total))
}

impl AnalyticsService {
    /// Record an upstream person's coarse bands. Nothing else about them is taken.
    pub async fn set_demographics(
        &self,
        person_id: uuid::Uuid,
        age_band: Option<&str>,
        quintile: Option<i16>,
        source: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        if source.trim().is_empty() {
            return Err(Error::validation(
                "source must say where the bands come from",
            ));
        }
        let max_band = deprivation_bands()?;
        if let Some(q) = quintile
            && !(1..=max_band).contains(&q)
        {
            return Err(Error::validation(format!(
                "deprivation_quintile is 1 to {max_band}"
            )));
        }
        let txn = self.db.begin_txn().await?;
        txn
            .run(Stmt::new("INSERT INTO person_demographics (person_id, age_band, deprivation_quintile, source, deprivation_scale) VALUES ($1,$2,$3,$4,$5) \
                 ON CONFLICT (person_id) DO UPDATE SET age_band = $2, deprivation_quintile = $3, source = $4, deprivation_scale = $5, updated_at = now(), retry_after = NULL, \
                   bands_since = CASE WHEN (person_demographics.age_band, person_demographics.deprivation_quintile, person_demographics.deprivation_scale) IS DISTINCT FROM ($2, $3, $5) \
                     THEN now() ELSE person_demographics.bands_since END",
                [
                    person_id.into(),
                    age_band.map(String::from).into(),
                    quintile.into(),
                    source.trim().into(),
                    quintile.map(|_| max_band).into(),
                ],
            ))
            .await
            .map_err(|e| {
                if crate::db::sql::is_rejected_statement(&e) {
                    Error::validation("age_band must be one of 0-15, 16-24, 25-34, 35-44, 45-54, 55-64, 65-74, 75+")
                } else {
                    e
                }
            })?;
        AuditLogRepository::log(
            &txn,
            "patient",
            person_id,
            "demographic_bands_set",
            None,
            Some(serde_json::json!({ "source": source.trim() })),
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok(())
    }

    /// Load a postcode to quintile lookup the health board supplies, as CSV lines `postcode,quintile` (a header
    /// line is allowed). Replaces any earlier row for the same postcode. Bad lines are counted and skipped,
    /// never guessed at. The PAS ships no data of its own.
    pub async fn load_deprivation_lookup(
        &self,
        csv: &str,
        dataset: &str,
        loaded_by: &str,
        ctx: &UserContext,
    ) -> Result<(u64, u64)> {
        let (dataset, by) = (dataset.trim(), loaded_by.trim());
        if dataset.is_empty() || by.is_empty() {
            return Err(Error::validation("name the dataset and who loaded it"));
        }
        let max_band = deprivation_bands()?;
        let (rows, total) = lookup_rows(csv, max_band)?;
        let loaded = crate::arith::narrow::<u64, _>("rows loaded", rows.len())?;
        let rejected = total
            .checked_sub(loaded)
            .ok_or_else(|| Error::internal("more postcodes than lookup lines"))?;
        let txn = self.db.begin_txn().await?;
        for chunk in rows.chunks(1000) {
            let mut sql = String::from(
                "INSERT INTO deprivation_lookup (country, postcode, quintile, dataset, loaded_by, scale) VALUES ",
            );
            let mut values: Vec<Param> = Vec::new();
            for (i, (country, pc, q)) in chunk.iter().enumerate() {
                if i > 0 {
                    sql.push(',');
                }
                let b = values.len();
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "RCA-EXC-2: `b` is the length of a parameter list built from one chunk of rows, six per row, far below usize::MAX"
                )]
                sql.push_str(&format!(
                    "(${},${},${},${},${},${})",
                    b + 1,
                    b + 2,
                    b + 3,
                    b + 4,
                    b + 5,
                    b + 6
                ));
                values.extend([
                    country.clone().into(),
                    pc.clone().into(),
                    (*q).into(),
                    dataset.into(),
                    by.into(),
                    max_band.into(),
                ]);
            }
            sql.push_str(" ON CONFLICT (country, postcode) DO UPDATE SET quintile = EXCLUDED.quintile, scale = EXCLUDED.scale, dataset = EXCLUDED.dataset, loaded_by = EXCLUDED.loaded_by, loaded_at = now()");
            txn.run(Stmt::new(sql, values)).await?;
        }
        AuditLogRepository::log(
            &txn,
            "deprivation_lookup",
            uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, dataset.as_bytes()),
            "deprivation_lookup_loaded",
            None,
            Some(serde_json::json!({ "dataset": dataset, "loaded_by": by, "loaded": loaded, "rejected": rejected })),
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok((loaded, rejected))
    }

    /// Fill `person_demographics` for people who have appointments and no bands yet (or stale ones): the age
    /// band from the date of birth and the quintile from the postcode, looked up in the board's own table.
    /// Only the two coarse bands are kept; the date of birth and postcode are read, used and not stored.
    /// A person with no usable date or no matching postcode gets the part that is known. Returns how many
    /// people were updated and how many upstream requests failed.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
    )]
    pub async fn refresh_demographics(
        &self,
        people: &dyn crate::upstream::PersonClient,
        limit: i64,
        upstream_ctx: &crate::upstream::UserContext,
        ctx: &UserContext,
    ) -> Result<(u64, u64)> {
        let limit = in_range("limit", limit, 1, 5000)?;
        // A band out of another number of bands is read again at once, and only a table loaded for this number is used.
        let bands = deprivation_bands()?;
        let ids = self
            .db
            .all(Stmt::new(
                "SELECT a.person_id FROM appointments a \
                 LEFT JOIN person_demographics d ON d.person_id = a.person_id \
                 WHERE a.deleted_at IS NULL AND (d.person_id IS NULL OR d.retry_after <= now() OR \
                    (d.retry_after IS NULL AND (d.updated_at < now() - interval '90 days' OR \
                       (d.deprivation_quintile IS NOT NULL AND d.deprivation_scale IS DISTINCT FROM $2)))) \
                 GROUP BY a.person_id ORDER BY max(a.updated_at) DESC, a.person_id LIMIT $1",
                [limit.into(), bands.into()],
            ))
            .await?;
        let mut n: u64 = 0;
        let mut failed = 0;
        for r in ids {
            let id: uuid::Uuid = r.col("person_id")?;
            // Preserve any previous observation and its time during an outage.
            let Ok(person) = people.get(id, upstream_ctx).await else {
                self.db.run(Stmt::new("INSERT INTO person_demographics (person_id, source, retry_after) \
                     VALUES ($1, 'refresh:unavailable', now() + interval '48 hours') \
                     ON CONFLICT (person_id) DO UPDATE SET retry_after = EXCLUDED.retry_after \
                     WHERE person_demographics.updated_at < now() - interval '90 days' OR person_demographics.retry_after IS NOT NULL OR \
                       (person_demographics.deprivation_quintile IS NOT NULL AND person_demographics.deprivation_scale IS DISTINCT FROM $2)",
                     [id.into(), bands.into()])).await?;
                failed += 1;
                continue;
            };
            let band = person
                .data
                .get("birth_date")
                .or_else(|| person.data.get("birthDate"))
                .and_then(|v| v.as_str())
                .and_then(|d| d.parse::<jiff::civil::Date>().ok())
                .map(|d| {
                    age_band(
                        d,
                        Timestamp::now()
                            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                            .date(),
                    )
                });
            let area = person
                .data
                .get("addresses")
                .and_then(|a| residential_area(a, crate::communication::contact_points::today()));
            let (quintile, dataset): (Option<i16>, Option<String>) = match area {
                Some(area) => {
                    let matches = self
                        .db
                        .all(Stmt::new(
                            "SELECT country, quintile, dataset FROM deprivation_lookup WHERE postcode = $1 AND scale = $2",
                            [area.postcode.into(), bands.into()],
                        ))
                        .await?;
                    let mut rows: Vec<(String, Option<i16>, Option<String>)> = Vec::new();
                    for r in matches {
                        rows.push((r.col("country")?, r.col("quintile")?, r.col("dataset")?));
                    }
                    let exact = area.country.as_deref().and_then(|c| {
                        rows.iter()
                            .find(|(rc, _, _)| rc == c)
                            .map(|(_, q, d)| (*q, d.clone()))
                    });
                    if let Some(found) = exact {
                        found
                    } else if let [(rc, q, d)] = rows.as_slice()
                        && rc.is_empty()
                    {
                        (*q, d.clone())
                    } else {
                        (None, None)
                    }
                }
                None => (None, None),
            };
            let fallback = if band.is_some() {
                "age-only"
            } else {
                "unknown"
            };
            let source = format!("refresh:{}", dataset.as_deref().unwrap_or(fallback));
            self.set_demographics(id, band, quintile, &source, ctx)
                .await?;
            n += 1;
        }
        Ok((n, failed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_postcodes_are_refused_across_insert_batches() {
        use std::fmt::Write;
        let mut csv = String::from("postcode,quintile\nxy1 1aa,1\n");
        for i in 0..1000 {
            writeln!(csv, "AB{i:03}CD,2").unwrap();
        }
        csv.push_str("XY11AA,5\n");
        let (rows, total) = lookup_rows(&csv, 5).unwrap();
        assert_eq!(total, 1002);
        assert_eq!(rows.len(), 1000);
        assert!(
            rows.iter()
                .all(|(c, pc, q)| c.is_empty() && pc != "XY11AA" && *q == 2)
        );
    }

    #[test]
    fn country_scoped_postcodes_keep_overlapping_codes_separate_and_reject_mixed_scope() {
        let csv = "country,postcode,quintile\nbe,1000,2\nCH,1000,5\nBE,2000,1\n,2000,1\n";
        let (rows, total) = lookup_rows(csv, 5).unwrap();
        assert_eq!(total, 4);
        assert_eq!(
            rows,
            vec![
                ("BE".into(), "1000".into(), 2),
                ("CH".into(), "1000".into(), 5),
            ]
        );
    }

    #[test]
    fn configurable_band_count_accepts_deciles_and_band_header() {
        let csv = "country,postcode,band\nNZ,6011,10\nNZ,6012,1\nNZ,6013,11\nNZ,6014,0\n";
        let (rows, total) = lookup_rows(csv, 10).unwrap();
        assert_eq!(total, 4);
        assert_eq!(
            rows,
            vec![
                ("NZ".into(), "6011".into(), 10),
                ("NZ".into(), "6012".into(), 1),
            ]
        );
        // Same CSV under default quintiles (5) rejects band 10.
        let (quintile_rows, _) = lookup_rows(csv, 5).unwrap();
        assert_eq!(quintile_rows, vec![("NZ".into(), "6012".into(), 1)]);
    }

    #[tokio::test]
    async fn set_demographics_validates_source_and_quintile_and_propagates_db_errors() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = AnalyticsService::new(pool);
        let ctx = UserContext::system();
        let pid = uuid::Uuid::new_v4();

        assert!(
            svc.set_demographics(pid, Some("25-34"), Some(3), "   ", &ctx)
                .await
                .is_err()
        );
        assert!(
            svc.set_demographics(pid, Some("25-34"), Some(0), "wimd", &ctx)
                .await
                .is_err()
        );
        assert!(
            svc.set_demographics(pid, Some("25-34"), Some(6), "wimd", &ctx)
                .await
                .is_err()
        );
        // Valid inputs propagate non-constraint DB error.
        assert!(
            svc.set_demographics(pid, Some("25-34"), Some(3), "wimd", &ctx)
                .await
                .is_err()
        );
    }
}
