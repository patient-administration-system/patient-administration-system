//! Closing the backfill loop (PILOT-8).
//!
//! When a slot is released, the next standby patient is offered it, for a limited time. They accept or
//! decline with a single-use link; if they decline, or the offer runs out, the next patient is offered it.
//!
//! - **Order is time on standby and nothing else.** Candidates come from [`StandbyService::candidates`],
//!   which orders by when they joined the list. No score, flag or guess about who is likely to accept takes
//!   part (NFR-11). A patient is offered a given release at most once.
//! - **One live offer per release.** The next offer is made only when the last one is answered or expires.
//! - **Time-limited.** An offer lasts `PAS_OFFER_MINUTES` (default 30) and never past the slot's start.
//! - **Accepting books the slot and takes them off standby in one transaction**, or neither happens. A
//!   slot that someone else has taken meanwhile is `missed`, not double-booked.
//! - **Safe links.** The token is opaque (244 bits), only its hash is stored, a GET reads and never acts,
//!   and the link works once.
//! - **Consent first.** The offer goes through the same choke point as every message: opt-outs and quiet
//!   hours apply. If a patient cannot be messaged, the offer simply runs out and the next patient is tried.
//!   When nobody could be told (messages are paused, it is a quiet hour, there is no address for the link or no
//!   carrier), no offer is made, because it would cost the patient their turn (FND-223); the slot waits.
//!   Nothing is sent unless `PAS_BACKFILL_OFFERS=true`.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::communication::CommunicationService;
use crate::communication::consent;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::inbound::messages;
use crate::models::communication::{DeliveryChannel, LetterStatus};
use crate::standby::{CandidateFilter, StandbyService};
use crate::{Error, Result};

pub const TEMPLATE_NAME: &str = "slot_offer";

/// How an offer can be sent, the first choice first.
const CHANNELS: [DeliveryChannel; 4] = [
    DeliveryChannel::Sms,
    DeliveryChannel::WhatsApp,
    DeliveryChannel::AppleMessages,
    DeliveryChannel::Email,
];

fn ttl() -> Result<SignedDuration> {
    Ok(SignedDuration::from_mins(env::int("PAS_OFFER_MINUTES")?))
}

pub fn enabled() -> Result<bool> {
    Ok(env::flag("PAS_BACKFILL_OFFERS")?)
}

use crate::config::env;
use crate::error::LogErr;
pub use crate::link_token::hash;
use crate::link_token::new_token;

#[derive(Debug, Clone, Serialize)]
pub struct Offer {
    pub id: Uuid,
    pub release_id: Uuid,
    pub slot_id: Uuid,
    pub person_id: Uuid,
    pub expires_at: Timestamp,
}

crate::string_enum! {
    /// What `slot_offers.status` stores (QUAL-28). An `open` offer past `expires_at` is read as expired before the
    /// sweep marks it; `missed` means the slot was taken by someone else while the offer was being accepted.
    pub enum SlotOfferStatus {
        Open = "open",
        Accepted = "accepted",
        Declined = "declined",
        Expired = "expired",
        Missed = "missed",
    }
}

/// Whether an offer link can still be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OfferState {
    Open,
    Used,
    Expired,
    Gone,
}

impl OfferState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Used => "used",
            Self::Expired => "expired",
            Self::Gone => "gone",
        }
    }
}

impl PartialEq<&str> for OfferState {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// What came of acting on an offer link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OfferStatus {
    Accepted,
    Declined,
    Gone,
}

impl OfferStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Declined => "declined",
            Self::Gone => "gone",
        }
    }
}

impl PartialEq<&str> for OfferStatus {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// What the offer page may show: the time and nothing about the service or anyone else.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct OfferInfo {
    /// `gone` means the slot was taken.
    pub state: OfferState,
    pub starts_at: Option<Timestamp>,
    pub time_zone: String,
    pub expires_at: Option<Timestamp>,
    pub actions: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct OfferOutcome {
    pub status: OfferStatus,
    pub starts_at: Option<Timestamp>,
    pub time_zone: String,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct TickReport {
    pub expired: usize,
    pub offered: usize,
    /// Releases that could not be offered because of an error; the next pass tries them again.
    pub failed: usize,
}

pub struct BackfillService {
    db: Pool,
    /// Swappable so a test can fix the time (QUAL-25); read and released at once, never held across `.await`.
    clock: std::sync::RwLock<crate::clock::SharedClock>,
    standby: Arc<StandbyService>,
    communication: Arc<CommunicationService>,
    link_base: Option<String>,
}

struct Row {
    id: Uuid,
    release_id: Uuid,
    slot_id: Uuid,
    standby_entry_id: Uuid,
    status: SlotOfferStatus,
    expires_at: Timestamp,
}

impl BackfillService {
    /// Use this clock from now on (tests: a fixed time; production keeps the system clock).
    pub fn set_clock(&self, clock: crate::clock::SharedClock) {
        *self.clock.write().unwrap_or_else(|p| p.into_inner()) = clock;
    }

    fn now(&self) -> Timestamp {
        let clock = self.clock.read().unwrap_or_else(|p| p.into_inner()).clone();
        clock.now()
    }

    pub fn new(
        db: Pool,
        standby: Arc<StandbyService>,
        communication: Arc<CommunicationService>,
    ) -> Self {
        Self {
            db,
            clock: std::sync::RwLock::new(crate::clock::system()),
            standby,
            communication,
            link_base: crate::link_token::base_address(),
        }
    }

    pub fn with_link_base(mut self, base: Option<String>) -> Self {
        self.link_base = crate::link_token::base(base);
        self
    }

    pub fn derive(&self) -> Self {
        let clock = self.clock.read().unwrap_or_else(|p| p.into_inner()).clone();
        Self {
            db: self.db.clone(),
            clock: std::sync::RwLock::new(clock),
            standby: self.standby.clone(),
            communication: self.communication.clone(),
            link_base: self.link_base.clone(),
        }
    }

    pub fn with_communication(mut self, c: Arc<CommunicationService>) -> Self {
        self.communication = c;
        self
    }

    async fn row_by_hash(&self, h: &str) -> Result<Row> {
        let r = self
            .db
            .one(Stmt::new(
                "SELECT id, release_id, slot_id, standby_entry_id, status, expires_at \
                 FROM slot_offers WHERE token_hash = $1",
                [h.into()],
            ))
            .await?
            // The same answer for a malformed and an unknown token.
            .ok_or_else(|| Error::not_found("this link is not valid"))?;
        Ok(Row {
            id: r.col("id")?,
            release_id: r.col("release_id")?,
            slot_id: r.col("slot_id")?,
            standby_entry_id: r.col("standby_entry_id")?,
            status: r.col::<String>("status")?.parse()?,
            expires_at: r.col("expires_at")?,
        })
    }

    async fn slot_start(&self, slot_id: Uuid) -> Result<Option<Timestamp>> {
        self.db
            .one(Stmt::new(
                "SELECT start_datetime FROM slots WHERE id = $1",
                [slot_id.into()],
            ))
            .await?
            .map(|r| r.col("start_datetime"))
            .transpose()
    }

    /// Offer an open release to the next standby patient, if there is one and no offer is live. Returns the
    /// offer and its token (shown once, for the message).
    pub async fn offer_next(&self, release_id: Uuid) -> Result<Option<(Offer, String)>> {
        // Paused for an incident (FR-248): an offer nobody can be told about would only run out and cost the
        // patient their turn, so none is made; the freed slot is offered after the pause is lifted.
        if crate::communication::pause::is_paused(&self.db).await? {
            return Ok(None);
        }
        let live = self
            .db
            .one(Stmt::new(
                "SELECT 1 AS ok FROM slot_offers WHERE release_id = $1 AND status = 'open'",
                [release_id.into()],
            ))
            .await?;
        if live.is_some() {
            return Ok(None);
        }
        let rel = self
            .db
            .one(Stmt::new(
                "SELECT r.slot_id, r.status, r.start_datetime, \
                   EXISTS (SELECT 1 FROM slots s WHERE s.id = r.slot_id AND s.status = 'free') \
                     AND NOT EXISTS (SELECT 1 FROM slot_proposals p WHERE p.slot_id = r.slot_id AND p.status = 'held' \
                       AND p.expires_at > now()) AS bookable \
                 FROM slot_releases r WHERE r.id = $1",
                [release_id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("slot release {release_id}")))?;
        let status: crate::standby::ReleaseStatus = rel.col::<String>("status")?.parse()?;
        let start: Timestamp = rel.col("start_datetime")?;
        let slot_id: Uuid = rel.col("slot_id")?;
        let now = self.now();
        // Closed since it was freed, because the clinician or room is away, nobody is offered it (FR-267). While it is held
        // for somebody, whoever accepted would be refused and have had their turn; it is offered if the hold ends (FND-173).
        if status != crate::standby::ReleaseStatus::Open
            || start <= now
            || !rel.col::<bool>("bookable")?
        {
            return Ok(None);
        }
        // Never offered this release before, in time-on-standby order and nothing else.
        let already: Vec<Uuid> = self
            .db
            .all(Stmt::new(
                "SELECT person_id FROM slot_offers WHERE release_id = $1",
                [release_id.into()],
            ))
            .await?
            .iter()
            .map(|r| r.col("person_id"))
            .collect::<Result<_>>()?;
        let candidates = self
            .standby
            .candidates(release_id, &CandidateFilter::default())
            .await?;
        let Some(next) = candidates
            .into_iter()
            .find(|c| !already.contains(&c.person_id))
        else {
            return Ok(None);
        };
        let token = new_token();
        let id = Uuid::new_v4();
        let expires_at = crate::time::plus(now, ttl()?)?.min(start);
        let txn = self.db.begin_txn().await?;
        let made = txn
            .run(Stmt::new("INSERT INTO slot_offers (id, release_id, slot_id, standby_entry_id, person_id, token_hash, expires_at) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
                [
                    id.into(),
                    release_id.into(),
                    slot_id.into(),
                    next.id.into(),
                    next.person_id.into(),
                    hash(&token).into(),
                    expires_at.into(),
                ],
            ))
            .await?;
        if made.rows_affected() == 0 {
            return Ok(None); // another scan made an offer first
        }
        AuditLogRepository::log_with(
            &txn,
            "slot_release",
            release_id,
            "offered",
            None,
            Some(serde_json::json!({ "offer_id": id, "expires_at": expires_at })),
            Some("backfill_offer"),
            None,
            &UserContext::system(),
        )
        .await?;
        txn.commit().await.map_err(Error::Database)?;
        let offer = Offer {
            id,
            release_id,
            slot_id,
            person_id: next.person_id,
            expires_at,
        };
        Ok(Some((offer, token)))
    }

    /// Tell the patient, through the same choke point as every message. Returns whether one was sent.
    pub async fn notify(&self, offer: &Offer, token: &str) -> Result<bool> {
        let Some(base) = &self.link_base else {
            return Ok(false); // no address to put in a link
        };
        let zone = messages::timezone()?;
        let Some(start) = self.slot_start(offer.slot_id).await? else {
            return Ok(false);
        };
        // The patient's own language picks the variant, whichever it is, as a reminder's does.
        let language = crate::contact::preferred_language(&self.db, offer.person_id).await?;
        let templates = crate::communication::reminders::ReminderService::new(
            self.db.clone(),
            self.communication.clone(),
        )
        .ensure_templates_named(TEMPLATE_NAME)
        .await?;
        let wanted = crate::communication::templates::choose(
            &templates,
            language.as_deref(),
            &crate::communication::templates::required_locales(),
        );
        let Some(template) = wanted else {
            return Ok(false);
        };
        let ctx = UserContext::system();
        let quiet = consent::QuietHours::from_env()?;
        let extra = serde_json::json!({
            "offer": {
                "when": messages::when_in(start, &template.locale, zone.clone()),
                "minutes": offer.expires_at.duration_since(self.now()).as_mins().max(1),
            },
            "offer_url": format!(
                "{base}/o/{token}?lang={}",
                crate::communication::templates::link_language(&template.locale)
            ),
        });
        for channel in CHANNELS {
            if !template.channels.contains(&channel) || !self.communication.channel_ready(channel) {
                continue;
            }
            if consent::is_intrusive(channel)
                && quiet.is_some_and(|q| q.contains(self.now(), zone.clone()))
            {
                // A short-lived offer is not worth waking anyone for; it runs out and the next is tried.
                continue;
            }
            match self
                .communication
                .generate_letter_for(
                    template.id,
                    offer.person_id,
                    None,
                    channel,
                    extra.clone(),
                    "slot_offer",
                    Some(offer.id.to_string()),
                    &ctx,
                )
                .await
            {
                Ok(l) if l.status == LetterStatus::Sent => {
                    self.db
                        .run(Stmt::new(
                            "UPDATE slot_offers SET message_sent = true WHERE id = $1",
                            [offer.id.into()],
                        ))
                        .await?;
                    return Ok(true);
                }
                Ok(_) => continue,
                Err(e) => {
                    tracing::info!(target: "pas::backfill", offer_id = %offer.id, "not messaged on {channel:?}: {e}");
                    continue;
                }
            }
        }
        Ok(false)
    }

    /// Why nobody could be told of an offer now, or `None`.
    fn nobody_can_be_told(&self) -> Result<Option<String>> {
        // No offer is made that could not say when the slot is (NFR-41).
        let zone = match messages::timezone() {
            Ok(zone) => zone,
            Err(e) => return Ok(Some(e.to_string())),
        };
        if self.link_base.is_none() {
            return Ok(Some("PAS_LINK_BASE_URL is not set".into()));
        }
        if !CHANNELS
            .iter()
            .any(|c| self.communication.channel_ready(*c))
        {
            return Ok(Some("no carrier for messages is set up".into()));
        }
        // An offer lasts minutes. In a quiet hour a text is held back, and an email is not read in time.
        if consent::QuietHours::from_env()?.is_some_and(|q| q.contains(self.now(), zone)) {
            return Ok(Some("it is a quiet hour".into()));
        }
        Ok(None)
    }

    /// Offer and notify. Used by the release hook and the scheduler.
    pub async fn offer_and_notify(&self, release_id: Uuid) -> Result<bool> {
        // The release stays open, and is offered when somebody can be told.
        if let Some(why) = self.nobody_can_be_told()? {
            tracing::info!(target: "pas::backfill", "no offer made: {why}");
            return Ok(false);
        }
        match self.offer_next(release_id).await? {
            Some((offer, token)) => {
                if let Err(e) = self.notify(&offer, &token).await {
                    tracing::warn!(target: "pas::backfill", "could not notify: {e}");
                }
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// A cancellation freed a slot: if offers are switched on, offer it.
    pub async fn on_cancelled(&self, appointment_id: Uuid) -> Result<()> {
        if !enabled()? {
            return Ok(());
        }
        let rel = self
            .db
            .one(Stmt::new(
                "SELECT id FROM slot_releases WHERE appointment_id = $1 AND status = 'open' \
                 ORDER BY released_at DESC LIMIT 1",
                [appointment_id.into()],
            ))
            .await?;
        if let Some(r) = rel {
            let id: Uuid = r.col("id")?;
            self.offer_and_notify(id).await?;
        }
        Ok(())
    }

    /// Expire offers past their time, then offer every freed slot that nobody has an offer for: one whose offer ran out,
    /// and one that was freed while messages were paused or whose first offer failed (FR-96, FR-248).
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each counter here rises by one per item of a collection already in memory, or per event handled, so it cannot reach the maximum of its type"
    )]
    pub async fn tick(&self, now: Timestamp) -> Result<TickReport> {
        let rows = self
            .db
            .all(Stmt::new(
                "UPDATE slot_offers SET status = 'expired', answered_at = $1 \
                 WHERE status = 'open' AND expires_at <= $1 RETURNING release_id",
                [now.into()],
            ))
            .await?;
        let mut report = TickReport {
            expired: rows.len(),
            ..Default::default()
        };
        let waiting = self
            .db
            .all(Stmt::new(
                "SELECT r.id FROM slot_releases r JOIN slots s ON s.id = r.slot_id AND s.status = 'free' \
                 WHERE r.status = 'open' AND r.start_datetime > $1 \
                   AND NOT EXISTS (SELECT 1 FROM slot_offers o WHERE o.release_id = r.id AND o.status = 'open') \
                 ORDER BY r.start_datetime, r.id",
                [now.into()],
            ))
            .await?;
        for r in waiting {
            let id: Uuid = r.col("id")?;
            match self.offer_and_notify(id).await {
                Ok(made) => report.offered += usize::from(made),
                Err(e) => {
                    tracing::warn!(target: "pas::backfill", release_id = %id, "not offered on this pass: {e}");
                    report.failed += 1;
                }
            }
        }
        Ok(report)
    }

    /// Read-only. Never changes anything, however often or by whom it is called.
    pub async fn info(&self, token: &str) -> Result<OfferInfo> {
        let row = self.row_by_hash(&hash(token)).await?;
        let start = self.slot_start(row.slot_id).await?;
        let tz = crate::time::zone_name(&messages::timezone()?);
        let state = match row.status {
            SlotOfferStatus::Open if row.expires_at <= self.now() => OfferState::Expired,
            SlotOfferStatus::Open => OfferState::Open,
            SlotOfferStatus::Missed => OfferState::Gone,
            SlotOfferStatus::Expired => OfferState::Expired,
            SlotOfferStatus::Accepted | SlotOfferStatus::Declined => OfferState::Used,
        };
        Ok(OfferInfo {
            state,
            starts_at: if state == OfferState::Open {
                start
            } else {
                None
            },
            time_zone: tz,
            expires_at: (state == OfferState::Open).then_some(row.expires_at),
            actions: if state == OfferState::Open {
                vec!["accept", "decline"]
            } else {
                vec![]
            },
        })
    }

    /// Accept: claim the offer, book the slot, and take the patient off standby in one transaction so a
    /// failure or crash can never leave an accepted offer without an appointment.
    pub async fn accept(&self, token: &str, ctx: &UserContext) -> Result<OfferOutcome> {
        let h = hash(token);
        let row = self.row_by_hash(&h).await?;
        let tz = crate::time::zone_name(&messages::timezone()?);
        let now = self.now();
        if row.status != SlotOfferStatus::Open {
            return Err(Error::conflict("this offer has already been answered"));
        }
        if row.expires_at <= now {
            return Err(Error::validation("this offer has expired"));
        }
        let txn = self.db.begin_txn().await?;
        let locked = txn
            .one(Stmt::new(
                "SELECT status, expires_at FROM slot_offers WHERE id = $1 FOR UPDATE",
                [row.id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found("this link is not valid"))?;
        let locked_status: SlotOfferStatus = locked.col::<String>("status")?.parse()?;
        let locked_expires: Timestamp = locked.col("expires_at")?;
        if locked_status != SlotOfferStatus::Open {
            return Err(Error::conflict("this offer has already been answered"));
        }
        if locked_expires <= now {
            return Err(Error::validation("this offer has expired"));
        }
        match StandbyService::book_from_standby_tx(
            &txn,
            row.standby_entry_id,
            row.slot_id,
            None,
            ctx,
        )
        .await
        {
            Ok(appt) => {
                txn.run(Stmt::new(
                    "UPDATE slot_offers SET status = 'accepted', answered_at = $2, appointment_id = $3 \
                     WHERE id = $1",
                    [row.id.into(), now.into(), appt.id.into()],
                ))
                .await?;
                txn.commit().await.map_err(Error::Database)?;
                self.standby.publish_booked(&appt).await;
                Ok(OfferOutcome {
                    status: OfferStatus::Accepted,
                    starts_at: Some(appt.start_datetime),
                    time_zone: tz,
                })
            }
            // The slot went another way, or the patient is no longer on standby or has a clash: roll back
            // the booking transaction, mark this offer missed, and try the next patient.
            Err(Error::Conflict(_)) | Err(Error::NotFound(_)) => {
                drop(txn);
                self.answer(row.id, SlotOfferStatus::Missed, ctx).await?;
                self.offer_and_notify(row.release_id)
                    .await
                    .log_warn("slot offer");
                Ok(OfferOutcome {
                    status: OfferStatus::Gone,
                    starts_at: None,
                    time_zone: tz,
                })
            }
            // Unexpected error: dropping `txn` rolls everything back so the offer stays open.
            Err(e) => Err(e),
        }
    }

    /// Decline: the offer is over and the next patient is offered the slot.
    pub async fn decline(&self, token: &str, ctx: &UserContext) -> Result<OfferOutcome> {
        let row = self.row_by_hash(&hash(token)).await?;
        let tz = crate::time::zone_name(&messages::timezone()?);
        if row.expires_at <= self.now()
            || !self.answer(row.id, SlotOfferStatus::Declined, ctx).await?
        {
            return Err(Error::conflict(
                "this offer has already been answered or has expired",
            ));
        }
        self.offer_and_notify(row.release_id)
            .await
            .log_warn("slot offer");
        Ok(OfferOutcome {
            status: OfferStatus::Declined,
            starts_at: None,
            time_zone: tz,
        })
    }

    /// Close an open offer that ended without a booking, with its audit row. `false` when it was no longer open.
    async fn answer(
        &self,
        offer: Uuid,
        status: SlotOfferStatus,
        ctx: &UserContext,
    ) -> Result<bool> {
        let txn = self.db.begin_txn().await?;
        let Some(row) = txn
            .one(Stmt::new(
                "UPDATE slot_offers SET status = $2, answered_at = $3 \
                 WHERE id = $1 AND status = 'open' RETURNING release_id",
                [offer.into(), status.as_str().into(), self.now().into()],
            ))
            .await?
        else {
            return Ok(false);
        };
        let release: Uuid = row.col("release_id")?;
        AuditLogRepository::log(
            &txn,
            "slot_offer",
            offer,
            status.as_str(),
            None,
            Some(serde_json::json!({ "release_id": release })),
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok(true)
    }

    /// Offers for a release, oldest first (for staff).
    pub async fn offers_for_release(&self, release_id: Uuid) -> Result<Vec<ReleaseOffer>> {
        let rows = self
            .db
            .all(Stmt::new(
                "SELECT id, status, offered_at, expires_at, message_sent FROM slot_offers \
                 WHERE release_id = $1 ORDER BY offered_at",
                [release_id.into()],
            ))
            .await?;
        rows.iter()
            .map(|r| {
                Ok(ReleaseOffer {
                    id: r.col("id")?,
                    status: r.col::<String>("status")?.parse::<SlotOfferStatus>()?,
                    offered_at: r.col("offered_at")?,
                    expires_at: r.col("expires_at")?,
                    message_sent: r.col("message_sent")?,
                })
            })
            .collect()
    }
}

/// One offer of a released slot and how it ended (`GET /api/slot-releases/{id}/offers`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ReleaseOffer {
    pub id: Uuid,
    pub status: SlotOfferStatus,
    pub offered_at: Timestamp,
    pub expires_at: Timestamp,
    pub message_sent: bool,
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn an_offers_state_and_status_are_written_as_their_snake_case_words() {
        let states = [
            OfferState::Open,
            OfferState::Used,
            OfferState::Expired,
            OfferState::Gone,
        ];
        assert_eq!(
            states.map(OfferState::as_str),
            ["open", "used", "expired", "gone"]
        );
        let statuses = [
            OfferStatus::Accepted,
            OfferStatus::Declined,
            OfferStatus::Gone,
        ];
        assert_eq!(
            statuses.map(OfferStatus::as_str),
            ["accepted", "declined", "gone"]
        );
        // The words are also what the JSON carries, and what a test may compare with.
        assert_eq!(
            serde_json::to_value(OfferState::Expired).unwrap(),
            "expired"
        );
        assert_eq!(
            serde_json::to_value(OfferStatus::Declined).unwrap(),
            "declined"
        );
        assert!(OfferState::Gone == "gone");
        assert!(OfferStatus::Accepted == "accepted");
        assert!(OfferStatus::Accepted != "declined");
    }
}
