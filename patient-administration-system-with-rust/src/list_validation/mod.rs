//! Waiting-list validation campaigns (NEW-2).
//!
//! A campaign takes the pathways that have waited longest and asks, one by one, whether the care is still
//! needed (the CAP-8 "still needed?" check, made in bulk). The rules, each tested:
//!
//! - **Nothing removes anyone by itself.** A removal is a named person's decision, taken after the patient
//!   said the care is no longer needed, or after they were asked, did not answer, were sent a letter and the
//!   wait for a reply to it ran out. The code will not let a step be skipped: a patient whom nobody could ask is
//!   sent the letter only with the reason (FND-83).
//! - **A patient who said they still need it, or are unsure, is never removed** by the campaign, whichever screen
//!   the answer was recorded on (FND-80).
//! - **A patient with an open suspicion of a serious condition is never in a campaign**, on any service, and is
//!   never removed (FND-81).
//! - **Nobody is removed from a list whose clock has stopped** (FND-82).
//! - **Urgent pathways are never in a campaign.** A service listed for human follow-up
//!   ([`crate::follow_up`]) is left out of the cohort and refused at the decision.
//! - **A removal is recorded as one** (state `removed`, the clock stopped with the reason
//!   `validation_removal`), so it is reported apart from treatment, and it can be **reinstated** within
//!   [`REINSTATE_DAYS`]: the waiting-list entry goes back and the clock continues as if nothing had happened.
//!
//! Nothing here contacts the patient: until a carrier exists (NOT-3) a person asks, by phone or text, and
//! records it. The letter is posted by a person and recorded.

use crate::db::sql::Pool;
use jiff::Timestamp;
use uuid::Uuid;

use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::repositories::outbox::OutboxRepository;
use crate::waits::WaitsService;
use crate::{Error, Result};

// The states, answers, shapes and decision rules are domain rules (QUAL-52).
pub use patient_administration_system_domain::list_validation::*;

mod cohort;
mod decision;
mod read;
mod steps;

pub struct ListValidationService {
    db: Pool,
    waits: std::sync::Arc<WaitsService>,
}

const ITEM_COLS: &str = "i.id, i.campaign_id, i.pathway_id, i.person_id, i.target_service, i.state, i.answer, \
    i.asked_at, i.letter_sent_at, i.final_by, i.decided_by, i.removed_at, \
    CASE WHEN i.state = 'asked' AND current_date > c.reply_by THEN 'letter_due' \
         WHEN i.state = 'selected' AND current_date > c.reply_by THEN 'ask_due' \
         WHEN i.state = 'answered' AND i.answer = 'no_longer_needed' THEN 'decision_due' \
         WHEN i.state = 'letter_sent' AND current_date > i.final_by THEN 'decision_due' END AS next";

impl ListValidationService {
    pub fn new(db: Pool, waits: std::sync::Arc<WaitsService>) -> Self {
        Self { db, waits }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn start_and_step_validation_rejects_bad_inputs_before_db() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let svc =
            ListValidationService::new(pool.clone(), std::sync::Arc::new(WaitsService::new(pool)));
        let ctx = UserContext::system();
        let base = || NewCampaign {
            name: "Autumn review".into(),
            started_by: "Dr Evans".into(),
            service_type: Some("cardiology".into()),
            min_weeks: Some(12),
            limit: 10,
            reply_in_days: 14,
            final_wait_days: 14,
        };

        let mut c = base();
        c.name = "  ".into();
        assert!(svc.start(c, &ctx).await.is_err());

        let mut c = base();
        c.service_type = Some("".into());
        assert!(svc.start(c, &ctx).await.is_err());

        let mut c = base();
        c.service_type = Some("x".repeat(201));
        assert!(svc.start(c, &ctx).await.is_err());

        let mut c = base();
        c.limit = 0;
        assert!(svc.start(c, &ctx).await.is_err());

        let mut c = base();
        c.reply_in_days = -1;
        assert!(svc.start(c, &ctx).await.is_err());

        let mut c = base();
        c.final_wait_days = 0;
        assert!(svc.start(c, &ctx).await.is_err());

        let mut c = base();
        c.min_weeks = Some(0);
        assert!(svc.start(c, &ctx).await.is_err());

        // service_type: None + min_weeks: None reaches DB (fails on closed pool).
        let mut c = base();
        c.service_type = None;
        c.min_weeks = None;
        assert!(svc.start(c, &ctx).await.is_err());

        // steps.rs: invalid channel and invalid answer rejected before DB.
        assert!(
            svc.mark_asked(
                Uuid::new_v4(),
                Uuid::new_v4(),
                "Clerk",
                "carrier_pigeon",
                &ctx
            )
            .await
            .is_err()
        );
        assert!(
            svc.record_answer(Uuid::new_v4(), Uuid::new_v4(), "maybe_later", "Clerk", &ctx)
                .await
                .is_err()
        );
    }
}
