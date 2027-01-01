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

/// Whether `refusal` is a consent the patient took back after they gave `consent`, for the same thing. Two records of one
/// person may say different things once they are merged, and the later word counts (FND-157). For marketing the purpose
/// does not matter: no means no more of it.
fn overrides(refusal: &Consent, consent: &Consent) -> bool {
    let Some(day) = refusal.revoked_date else {
        return false;
    };
    refusal.consent_type == consent.consent_type
        && (refusal.consent_type == ConsentType::Marketing || refusal.purpose == consent.purpose)
        && (day, refusal.updated_at) > (consent.granted_date, consent.created_at)
}

/// Active, unexpired, unrevoked consents of `kind` for `person_id`, that they have not taken back since.
pub async fn active_consents<C: Conn>(
    conn: &C,
    person_id: Uuid,
    kind: ConsentType,
) -> Result<Vec<Consent>> {
    Ok(standing(
        &ConsentRepository::list_for_patient(conn, person_id).await?,
        kind,
    ))
}

fn standing(all: &[Consent], kind: ConsentType) -> Vec<Consent> {
    let today = Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    all.iter()
        .filter(|c| c.consent_type == kind && c.revoked_date.is_none() && c.is_active(today))
        .filter(|c| !all.iter().any(|r| overrides(r, c)))
        .cloned()
        .collect()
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
    let all = ConsentRepository::list_for_patient(conn, person_id).await?;
    let active = standing(&all, ConsentType::Marketing);
    let refs: Vec<&Consent> = active.iter().collect();
    let withdrawn = active.is_empty()
        && all
            .iter()
            .any(|c| c.consent_type == ConsentType::Marketing && c.revoked_date.is_some());
    policy
        .allows_marketing(channel, &refs, withdrawn)
        .map_err(Error::forbidden)
}
