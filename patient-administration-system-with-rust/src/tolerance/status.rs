//! Part of [`super`]: status.

use super::*;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt};
use crate::paging::PageMeta;
use patient_administration_system_domain::arith::checked_sum;
use patient_administration_system_domain::arith::in_range;

/// Keep the `limit` worst rows, in the order they came. A list cut in that order alone could drop the one red
/// row and leave a page that says red overall with nothing red on it.
fn keep_worst<T>(rows: Vec<T>, limit: usize, rank: impl Fn(&T) -> u8) -> Vec<T> {
    if rows.len() <= limit {
        return rows;
    }
    let mut kept: Vec<(usize, T)> = rows.into_iter().enumerate().collect();
    kept.sort_by_key(|(_, r)| std::cmp::Reverse(rank(r)));
    kept.truncate(limit);
    kept.sort_by_key(|(i, _)| *i);
    kept.into_iter().map(|(_, r)| r).collect()
}

/// Cut `by_service` and `by_ward` to at most `limit` readings each, keeping the worst, and say whether either
/// lost any (QUAL-47). The whole-service `readings` are one per measure, and `overall` was read from everything
/// before the cut. (A free function: `Status` is a domain type and `PageMeta` a server one.)
#[expect(
    clippy::arithmetic_side_effects,
    reason = "RCA-EXC-2: the sum is of the lengths of two vectors held in memory, which together cannot exceed usize::MAX"
)]
pub fn page(mut status: Status, limit: i64) -> (Status, PageMeta) {
    let keep = usize::try_from(limit).unwrap_or(0);
    let before = status.by_service.len() + status.by_ward.len();
    status.by_service = keep_worst(status.by_service, keep, |r| r.rag.rank());
    status.by_ward = keep_worst(status.by_ward, keep, |r| r.rag.rank());
    let returned = status.by_service.len() + status.by_ward.len();
    let meta = PageMeta {
        limit,
        returned,
        truncated: returned < before,
        next: None,
    };
    (status, meta)
}

impl ToleranceService {
    /// Read every measure over the last `days` days (waits are as of now), for the whole service and then for
    /// each service and ward, and put each in its tier.
    pub async fn status(&self, days: i64) -> Result<Status> {
        let days = in_range("days", days, 1, 365)?;
        let to = Timestamp::now();
        let from = crate::time::minus(
            to,
            SignedDuration::from_hours(
                days.checked_mul(24)
                    .ok_or_else(|| crate::Error::validation("days is too large"))?,
            ),
        )?;
        let report = self
            .reports
            .clinic_activity(Some(from), Some(to), GroupBy::Day)
            .await?;
        let too_large = || crate::Error::internal("a total is too large to hold");
        let attended: i64 =
            checked_sum(report.rows.iter().map(|r| r.attended)).ok_or_else(too_large)?;
        let missed: i64 =
            checked_sum(report.rows.iter().map(|r| r.did_not_attend)).ok_or_else(too_large)?;
        let seen = crate::arith::add("appointments counted", attended, missed)?;
        let (beds, occupied) = self.bed_counts().await?;
        let (invoiced, collected, invoices) = self.money(from, to).await?;

        let mut measures = Vec::new();
        let mut whole = |key: &str, value: Option<f64>, sample: i64| {
            if let Some(m) = metric(key) {
                measures.push(Measure {
                    m,
                    scope: Scope::all(),
                    value,
                    sample,
                });
            }
        };
        whole(
            "wait_p90_weeks",
            (report.open_pathway_weeks.n > 0).then_some(report.open_pathway_weeks.p90),
            report.open_pathway_weeks.n,
        );
        whole(
            "lead_time_median_days",
            (report.lead_time_days.n > 0).then_some(report.lead_time_days.median),
            report.lead_time_days.n,
        );
        whole("did_not_attend_rate", share(missed, seen), seen);
        whole(
            "slot_utilisation",
            (report.total_slots > 0).then_some(report.utilization),
            report.total_slots,
        );
        whole("bed_occupancy", share(occupied, beds), beds);
        whole(
            "invoice_collection_rate",
            (invoiced > 0.0).then(|| (collected / invoiced).min(1.0)),
            invoices,
        );
        measures.extend(self.service_measures(from, to, &report).await?);
        measures.extend(self.ward_measures().await?);

        let rows = self.rows().await?;
        // A scope someone gave its own tolerance is always shown, even with nothing to measure yet.
        for r in rows.iter().filter(|r| r.scope.kind != ScopeKind::All) {
            let Some(m) = metric(&r.metric) else { continue };
            if !measures
                .iter()
                .any(|x| x.m.key == m.key && x.scope == r.scope)
            {
                measures.push(Measure {
                    m,
                    scope: r.scope.clone(),
                    value: None,
                    sample: 0,
                });
            }
        }
        let mut readings = Vec::new();
        let mut by_service = Vec::new();
        let mut by_ward = Vec::new();
        for x in measures {
            let (limits, customised) = Self::resolve(&rows, x.m, &x.scope);
            let reading = Reading {
                metric: x.m.key,
                kind: x.m.kind,
                label: x.m.label,
                unit: x.m.unit,
                direction: x.m.direction,
                scope_kind: x.scope.kind,
                scope_key: x.scope.key.clone(),
                limits,
                value: x.value.map(rounded),
                adverse_drift: x
                    .value
                    .map(|v| rounded(adverse_drift(v, limits.target, x.m.direction))),
                rag: x
                    .value
                    .map_or(Rag::NoData, |v| classify(v, limits, x.m.direction)),
                sample: x.sample,
                customised,
            };
            match x.scope.kind {
                ScopeKind::All => readings.push(reading),
                ScopeKind::Service => by_service.push(reading),
                ScopeKind::Ward => by_ward.push(reading),
            }
        }
        by_service.sort_by(|a, b| (&a.scope_key, a.metric).cmp(&(&b.scope_key, b.metric)));
        by_ward.sort_by(|a, b| (&a.scope_key, a.metric).cmp(&(&b.scope_key, b.metric)));
        let overall = readings
            .iter()
            .chain(&by_service)
            .chain(&by_ward)
            .map(|r| r.rag)
            .max_by_key(|r| r.rank())
            .unwrap_or(Rag::NoData);
        Ok(Status {
            from,
            to,
            overall,
            readings,
            by_service,
            by_ward,
        })
    }

    /// The four service-level measures for each service that has appointments, slots or open pathways.
    pub(super) async fn service_measures(
        &self,
        from: Timestamp,
        to: Timestamp,
        report: &crate::reports::Report,
    ) -> Result<Vec<Measure>> {
        let q = |sql: &str| Stmt::new(sql.to_string(), [from.into(), to.into()]);
        let visits = self
            .db
            .all(q(
                "SELECT sch.service_type AS svc, \
                   count(*) FILTER (WHERE a.status IN ('arrived','fulfilled'))::bigint AS attended, \
                   count(*) FILTER (WHERE a.status = 'no_show')::bigint AS missed, \
                   array_agg(floor(greatest(0, extract(epoch FROM (a.start_datetime - a.created_at)) / 86400))::float8) AS leads \
                 FROM appointments a JOIN slots sl ON sl.id = a.slot_id JOIN schedules sch ON sch.id = sl.schedule_id \
                 WHERE a.deleted_at IS NULL AND sch.service_type IS NOT NULL \
                   AND a.start_datetime >= $1 AND a.start_datetime < $2 GROUP BY 1",
            ))
.await?;
        let slots = self
            .db
            .all(q(
                "SELECT sch.service_type AS svc, count(*)::bigint AS slots, \
                   count(*) FILTER (WHERE sl.status = 'busy')::bigint AS busy \
                 FROM slots sl JOIN schedules sch ON sch.id = sl.schedule_id \
                 WHERE sch.service_type IS NOT NULL AND sl.start_datetime >= $1 AND sl.start_datetime < $2 GROUP BY 1",
            ))
.await?;

        use std::collections::BTreeMap;
        #[derive(Default)]
        struct Acc {
            attended: i64,
            missed: i64,
            leads: Vec<f64>,
            slots: i64,
            busy: i64,
            waits: Vec<f64>,
        }
        let mut by: BTreeMap<String, Acc> = BTreeMap::new();
        for r in &visits {
            let acc = by.entry(r.col("svc")?).or_default();
            acc.attended = r.col("attended")?;
            acc.missed = r.col("missed")?;
            acc.leads = r.col("leads")?;
        }
        for r in &slots {
            let acc = by.entry(r.col("svc")?).or_default();
            acc.slots = r.col("slots")?;
            acc.busy = r.col("busy")?;
        }
        for (svc, weeks) in &report.pathway_weeks {
            by.entry(svc.clone()).or_default().waits.push(*weeks);
        }

        let mut out = Vec::new();
        for (svc, acc) in by {
            let scope = Scope {
                kind: ScopeKind::Service,
                key: svc,
            };
            let mut add = |key: &str, value: Option<f64>, sample: i64| {
                if let (Some(m), true) = (metric(key), sample > 0) {
                    out.push(Measure {
                        m,
                        scope: scope.clone(),
                        value,
                        sample,
                    });
                }
            };
            let seen = crate::arith::add("appointments counted", acc.attended, acc.missed)?;
            let waits = crate::reports::stats(acc.waits);
            add("wait_p90_weeks", Some(waits.p90), waits.n);
            let leads = crate::reports::stats(acc.leads);
            add("lead_time_median_days", Some(leads.median), leads.n);
            add("did_not_attend_rate", share(acc.missed, seen), seen);
            add("slot_utilisation", share(acc.busy, acc.slots), acc.slots);
        }
        Ok(out)
    }

    pub(super) async fn ward_measures(&self) -> Result<Vec<Measure>> {
        let rows = self
            .db
            .all(Stmt::text("SELECT w.code AS ward, count(*)::bigint AS beds, \
                   count(*) FILTER (WHERE b.status = 'occupied')::bigint AS occupied \
                 FROM beds b JOIN rooms r ON r.id = b.room_id JOIN wards w ON w.id = r.ward_id GROUP BY w.code"
                    .to_string(),
            ))
.await?;
        let Some(m) = metric("bed_occupancy") else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for r in &rows {
            let beds: i64 = r.col("beds")?;
            let occupied: i64 = r.col("occupied")?;
            out.push(Measure {
                m,
                scope: Scope {
                    kind: ScopeKind::Ward,
                    key: r.col("ward")?,
                },
                value: share(occupied, beds),
                sample: beds,
            });
        }
        Ok(out)
    }

    pub(super) async fn bed_counts(&self) -> Result<(i64, i64)> {
        let row = self
            .db
            .one(Stmt::text("SELECT count(*)::bigint AS beds, count(*) FILTER (WHERE status = 'occupied')::bigint AS occupied FROM beds"
                    .to_string(),
            ))
.await?;
        let Some(r) = row else { return Ok((0, 0)) };
        Ok((r.col("beds")?, r.col("occupied")?))
    }

    /// Money invoiced and collected on invoices finalised in the window. Amounts are summed as written, so
    /// this assumes one currency; a second currency in the window would be added into the same total.
    pub(super) async fn money(&self, from: Timestamp, to: Timestamp) -> Result<(f64, f64, i64)> {
        let row = self
            .db
            .one(Stmt::new("SELECT COALESCE(sum(i.total_value::numeric), 0)::float8 AS invoiced, \
                        COALESCE((SELECT sum(p.amount_value::numeric) FROM payments p \
                                  JOIN invoices i2 ON i2.id = p.invoice_id \
                                  WHERE i2.status <> 'void' AND i2.finalized_at >= $1 AND i2.finalized_at < $2), 0)::float8 AS collected, \
                        count(*)::bigint AS n \
                 FROM invoices i WHERE i.status <> 'void' AND i.finalized_at >= $1 AND i.finalized_at < $2",
                [from.into(), to.into()],
            ))
.await?;
        let Some(r) = row else {
            return Ok((0.0, 0.0, 0));
        };
        Ok((r.col("invoiced")?, r.col("collected")?, r.col("n")?))
    }
}

#[cfg(test)]
mod tests {
    use super::keep_worst;

    #[test]
    fn a_list_that_is_cut_keeps_its_worst_rows_in_their_own_order() {
        // (name, rank): the red rows are last alphabetically, so a plain cut would lose them.
        let rows = vec![("a", 1), ("b", 3), ("c", 0), ("d", 2), ("e", 3)];
        assert_eq!(
            keep_worst(rows.clone(), 3, |r| r.1),
            vec![("b", 3), ("d", 2), ("e", 3)]
        );
        assert_eq!(keep_worst(rows.clone(), 1, |r| r.1), vec![("b", 3)]);
        assert_eq!(keep_worst(rows.clone(), 5, |r| r.1), rows, "nothing to cut");
    }

    #[tokio::test]
    async fn status_rejects_overflowing_days_window_before_db() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc = super::ToleranceService::new(pool);
        let err = svc.status(i64::MAX).await.expect_err("overflow days");
        assert!(matches!(err, crate::Error::Validation(_)));
    }
}
