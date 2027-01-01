//! A privacy-safe analytics feed (CAP-11).
//!
//! Counts of appointments by chosen dimensions (specialty, language, age band, deprivation quintile, time
//! of day, outcome, notice class), with no identifier anywhere in the output and small cells suppressed.
//!
//! - **Suppression.** A cell under `k` (default `PAS_ANALYTICS_K`, 10) is not shown: its count is withheld,
//!   not shown as zero. A caller can ask for a larger `k`, never a smaller one.
//! - **No subtraction.** The grand total is published so the feed reconciles, unless it is itself under `k`.
//!   So that a hidden cell cannot be read off as a total minus the visible cells, others are suppressed with it
//!   ([`suppress_with_margins`]: the grand total, and the row and column totals another query would give).
//! - **Unknown is a value.** An appointment missing a dimension counts under `unknown`, so totals reconcile.
//!
//! Age band and deprivation quintile come from `person_demographics`, which an upstream job fills with the
//! coarse bands only. Time of day is in the clinic's time zone.

use crate::db::sql::Pool;
use jiff::Timestamp;

use crate::config::env;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::{Error, Result};

mod budget;
mod demographics;
pub(crate) mod dims;
mod reports;
pub use demographics::deprivation_bands;
use dims::Sql;
pub use patient_administration_system_domain::analytics::*;

pub struct AnalyticsService {
    db: Pool,
}

impl AnalyticsService {
    pub fn new(db: Pool) -> Self {
        Self { db }
    }
}
