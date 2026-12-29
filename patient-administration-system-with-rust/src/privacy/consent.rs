//! Requiring a patient's consent before a use that needs it (DTAC-7).
//!
//! Consent is not the basis for the PAS's core work (direct care and the messages that go with it); it is
//! needed for the uses that go beyond that: marketing, research, sharing with third parties. A handler for
//! such a use calls [`require_consent`] first and answers 403 without it. Today the only such use is a
//! marketing message ([`crate::communication::CommunicationService`] refuses one without a
//! `marketing` consent). Any future research or sharing endpoint MUST call this before it reads or sends
//! anything about an identifiable patient; `governance/messaging-rules.md` says the same.
//!
//! **Never call it before a write to the provider's own record** (FR-278). Staff record the care they give and the
//! work around it whatever the patient has refused: a refusal limits who the record is sent or shown to, not
//! whether it is kept.

use crate::db::sql::Conn;
use jiff::Timestamp;
use uuid::Uuid;

use crate::communication::consent::MarketingConsentPolicy;
use crate::db::repositories::consent::ConsentRepository;
use crate::models::communication::DeliveryChannel;
use crate::models::consent::{Consent, ConsentType};
use crate::{Error, Result};

/// Active, unexpired, unrevoked consents of `kind` for `person_id`.
pub async fn active_consents<C: Conn>(
    conn: &C,
    person_id: Uuid,
    kind: ConsentType,
) -> Result<Vec<Consent>> {
    let today = Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    Ok(ConsentRepository::list_for_patient(conn, person_id)
        .await?
        .into_iter()
        .filter(|c| c.consent_type == kind && c.revoked_date.is_none() && c.is_active(today))
        .collect())
}

/// Is there an active, unexpired, unrevoked consent of this type for the patient?
pub async fn has_consent<C: Conn>(conn: &C, person_id: Uuid, kind: ConsentType) -> Result<bool> {
    Ok(!active_consents(conn, person_id, kind).await?.is_empty())
}

/// Refuse (403) unless the patient has an active consent of this type.
pub async fn require_consent<C: Conn>(conn: &C, person_id: Uuid, kind: ConsentType) -> Result<()> {
    if has_consent(conn, person_id, kind).await? {
        Ok(())
    } else {
        Err(Error::forbidden(format!(
            "the patient has not given an active {kind:?} consent"
        )))
    }
}

/// Refuse (403) unless the configured marketing-consent policy (`PAS_MARKETING_POLICY`, default
/// `explicit_opt_in`) permits a marketing message to `person_id` on `channel` (FR-121, QUAL-40 #11).
pub async fn require_marketing_allowed<C: Conn>(
    conn: &C,
    person_id: Uuid,
    channel: DeliveryChannel,
) -> Result<()> {
    let policy = MarketingConsentPolicy::from_env()?;
    let active = active_consents(conn, person_id, ConsentType::Marketing).await?;
    let refs: Vec<&Consent> = active.iter().collect();
    policy
        .allows_marketing(channel, &refs)
        .map_err(Error::forbidden)
}
