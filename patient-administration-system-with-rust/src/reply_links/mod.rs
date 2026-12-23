//! Single-use reply links for messages (CAP-13).
//!
//! A message carries one link, `{PAS_LINK_BASE_URL}/r/{token}`. The patient opens it, sees their
//! appointment time, and taps Confirm, Cancel, Reschedule or Help. The design is defensive:
//!
//! - **The token is opaque.** 244 bits of randomness, nothing about the patient or appointment in it. Only
//!   its SHA-256 is stored, so a leaked database gives out no working links.
//! - **Opening a link changes nothing.** `info` is read-only. Email security scanners, link previews and
//!   chat apps follow links; if opening confirmed or cancelled, they would cancel appointments. Only a
//!   deliberate tap, which is a `POST`, acts.
//! - **Cancel asks "Are you sure?"** The first cancel tap returns `needs_confirmation` and changes nothing;
//!   only a second, confirmed one cancels.
//! - **Single use, and it expires** when the appointment starts. Consuming is one atomic `UPDATE`, so two
//!   taps at once act once.
//! - **No clinical detail**: the page shows the time and the language, nothing more, until the patient signs
//!   in to the portal.
//! - The reply is applied through the same write-back as a text reply (CAP-2), so rules, audit and
//!   idempotency are shared.

use crate::communication::ladder::CallReason;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt};
use std::sync::Arc;

use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::audit::UserContext;
use crate::inbound::messages::{self, Kind, Lang};
use crate::rebooking::RebookService;
use crate::writeback::{ReplyAction, ReplyRequest, ReplyStatus, WriteBackService};
use crate::{Error, Result};

crate::string_enum! {
    /// What a reply used a link or a question for, as `reply_tokens.consumed_action` and
    /// `inbound_texts.pending_intent` store it (QUAL-28).
    pub enum ConsumedAction {
        Confirm = "confirm",
        Cancel = "cancel",
        Reschedule = "reschedule",
        Rebook = "rebook",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkAction {
    Confirm,
    Cancel,
    Reschedule,
    Help,
}

impl LinkAction {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "confirm" => Some(Self::Confirm),
            "cancel" => Some(Self::Cancel),
            "reschedule" => Some(Self::Reschedule),
            "help" => Some(Self::Help),
            _ => None,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Confirm => "confirm",
            Self::Cancel => "cancel",
            Self::Reschedule => "reschedule",
            Self::Help => "help",
        }
    }
}

/// Whether a reply link can still be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    Open,
    Used,
    Expired,
}

impl LinkState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Used => "used",
            Self::Expired => "expired",
        }
    }
}

impl PartialEq<&str> for LinkState {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// What came of acting on a reply link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkStatus {
    Confirmed,
    Cancelled,
    RebookOptions,
    Rebooked,
    HeldForCall,
    RescheduleRequested,
    NeedsConfirmation,
    Help,
    Rejected,
}

impl LinkStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Cancelled => "cancelled",
            Self::RebookOptions => "rebook_options",
            Self::Rebooked => "rebooked",
            Self::HeldForCall => "held_for_call",
            Self::RescheduleRequested => "reschedule_requested",
            Self::NeedsConfirmation => "needs_confirmation",
            Self::Help => "help",
            Self::Rejected => "rejected",
        }
    }
}

impl PartialEq<&str> for LinkStatus {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// What the link page may show: the time and the language, never a reason or a service.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct LinkInfo {
    pub state: LinkState,
    pub language: &'static str,
    /// The time in the patient's registered language, for a plain-text surface.
    pub when: String,
    /// The start instant and the clinic's time zone, so a page can format it in whatever language it is
    /// shown in (the registered language is only English or Welsh).
    pub starts_at: Option<Timestamp>,
    pub time_zone: String,
    pub actions: Vec<&'static str>,
}

/// One alternative time offered after Reschedule (CAP-5).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct LinkOption {
    pub slot_id: Uuid,
    pub starts_at: Timestamp,
    /// The time in the patient's registered language, for a plain-text surface.
    pub when: String,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct LinkOutcome {
    pub status: LinkStatus,
    pub language: &'static str,
    pub message: String,
    /// For `rebook_options`: the times on offer. Choose one with `POST /api/reply-links/{token}/rebook`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<LinkOption>,
    /// For a cancel that came with a reason (CAS-2): help that fits it, saying cancelling will not affect care.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub signpost: Option<String>,
    /// For `rebooked`: when the appointment now starts, so a page can show it in its own language.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub starts_at: Option<Timestamp>,
    pub time_zone: String,
}

pub struct ReplyLinks {
    db: Pool,
    writeback: Arc<WriteBackService>,
    rebook: Arc<RebookService>,
    help_line: Option<String>,
}

use crate::config::env;
use crate::error::LogErr;
pub use crate::link_token::hash;
use crate::link_token::new_token;

/// Mint a link token for an appointment. The plaintext is returned once, for the message; only its hash
/// is stored.
pub async fn mint<C: Conn>(
    conn: &C,
    appointment_id: Uuid,
    person_id: Uuid,
    expires_at: Timestamp,
) -> Result<String> {
    let token = new_token();
    conn.run(Stmt::new("INSERT INTO reply_tokens (token_hash, appointment_id, person_id, expires_at) VALUES ($1,$2,$3,$4)",
        [hash(&token).into(), appointment_id.into(), person_id.into(), expires_at.into()],
    ))
.await?;
    Ok(token)
}

/// How an outcome is shown to this patient.
struct View {
    lang: Lang,
    tz: jiff::tz::TimeZone,
}

impl View {
    fn out(&self, status: LinkStatus, message: String) -> LinkOutcome {
        LinkOutcome {
            status,
            language: self.lang.code(),
            message,
            options: vec![],
            signpost: None,
            starts_at: None,
            time_zone: crate::time::zone_name(&self.tz),
        }
    }
}

/// A link is used up when it was claimed and the claim either finished or is still recent (audit PA-03). A
/// claim older than two minutes whose outcome was never recorded was cut off (a crash or a database error
/// between the claim and the change), so the link counts as unused and may be claimed again. Running the
/// action again is safe: a confirm or a cancel goes through the write-back under the link's own message id
/// (`link-<hash>`), which applies at most once, and a reschedule request adds no second call while one is waiting. A
/// rebooking choice is not recovered this way (its claim stays used; see `choose`).
const USED_UP: &str = "consumed_at IS NOT NULL AND NOT ( \
     consumed_at < now() - interval '2 minutes' \
     AND ((consumed_action IN ('confirm', 'cancel') \
           AND NOT EXISTS (SELECT 1 FROM inbound_replies i WHERE i.message_id = 'link-' || reply_tokens.token_hash)) \
       OR (consumed_action = 'reschedule' \
           AND NOT EXISTS (SELECT 1 FROM staff_call_tasks t WHERE t.appointment_id = reply_tokens.appointment_id \
                           AND t.reason = 'reschedule_request' \
                           AND (t.handled_at IS NULL OR t.handled_at >= reply_tokens.consumed_at)))))";

struct Row {
    appointment_id: Uuid,
    person_id: Uuid,
    expires_at: Timestamp,
    consumed: bool,
}

impl ReplyLinks {
    pub fn new(db: Pool, writeback: Arc<WriteBackService>, rebook: Arc<RebookService>) -> Self {
        Self {
            db,
            writeback,
            rebook,
            help_line: env::text("PAS_HELP_LINE"),
        }
    }

    async fn row(&self, token: &str) -> Result<Row> {
        // A malformed token is the same "not valid" as an unknown one: no hint which.
        let invalid = || Error::not_found("this link is not valid");
        if token.len() != 64 || !token.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let r = self
            .db
            .one(Stmt::new(
                format!("SELECT appointment_id, person_id, expires_at, ({USED_UP}) AS consumed FROM reply_tokens WHERE token_hash = $1"),
                [hash(token).into()],
            ))
.await?
            .ok_or_else(invalid)?;
        Ok(Row {
            appointment_id: r.col("appointment_id")?,
            person_id: r.col("person_id")?,
            expires_at: r.col("expires_at")?,
            consumed: r.col("consumed")?,
        })
    }

    async fn lang(&self, person: Uuid) -> Result<Lang> {
        Ok(Lang::from_preference(
            crate::contact::preferred_language(&self.db, person)
                .await?
                .as_deref(),
        ))
    }

    /// Read-only. Never changes anything, however many times or by whom it is called.
    pub async fn info(&self, token: &str) -> Result<LinkInfo> {
        let zone = messages::timezone()?;
        let row = self.row(token).await?;
        let lang = self.lang(row.person_id).await?;
        let appt = AppointmentRepository::find_by_id(&self.db, row.appointment_id).await?;
        let starts_at = appt.as_ref().map(|a| a.start_datetime);
        let when = appt
            .map(|a| messages::when(a.start_datetime, lang, zone.clone()))
            // RCA-DECL-1: an appointment that no longer exists has no time to show.
            .unwrap_or(String::new());
        let state = if row.consumed {
            LinkState::Used
        } else if row.expires_at <= Timestamp::now() {
            LinkState::Expired
        } else {
            LinkState::Open
        };
        let actions = if state == LinkState::Open {
            vec!["confirm", "cancel", "reschedule", "help"]
        } else {
            vec![]
        };
        Ok(LinkInfo {
            state,
            language: lang.code(),
            when,
            starts_at,
            time_zone: crate::time::zone_name(&zone),
            actions,
        })
    }

    /// A deliberate tap. `confirmed` is the second step of Cancel and is ignored for the rest.
    pub async fn act(
        &self,
        token: &str,
        action: LinkAction,
        confirmed: bool,
        ctx: &UserContext,
    ) -> Result<LinkOutcome> {
        self.act_with(token, action, confirmed, None, ctx).await
    }

    /// [`Self::act`] where a cancelling patient may say why (CAS-2). The reason is recorded with the cancel
    /// and answered with help that fits it. It is optional and never required to cancel.
    pub async fn act_with(
        &self,
        token: &str,
        action: LinkAction,
        confirmed: bool,
        barrier: Option<crate::models::appointment::BarrierCode>,
        ctx: &UserContext,
    ) -> Result<LinkOutcome> {
        let row = self.row(token).await?;
        let view = View {
            lang: self.lang(row.person_id).await?,
            tz: messages::timezone()?,
        };
        let help = self.help_line.as_deref();

        if row.consumed {
            return Err(Error::conflict("this link has already been used"));
        }
        if row.expires_at <= Timestamp::now() {
            return Err(Error::validation("this link has expired"));
        }
        match action {
            // Help is information: it does not use the link up.
            LinkAction::Help => {
                return Ok(view.out(
                    LinkStatus::Help,
                    messages::text(view.lang, Kind::Help, "", help),
                ));
            }
            // The first Cancel tap only asks; nothing changes.
            LinkAction::Cancel if !confirmed => {
                return Ok(view.out(
                    LinkStatus::NeedsConfirmation,
                    messages::are_you_sure(view.lang),
                ));
            }
            _ => {}
        }

        // Reschedule first offers real alternative times (CAP-5). Offering is not acting: the link is not
        // used up and the appointment stands, so the patient can look, go back, or choose. If there is
        // nothing to offer, a person takes over (below).
        if action == LinkAction::Reschedule
            && let Some(offered) = self.alternatives(&row, &view).await
        {
            return Ok(offered);
        }

        // Read what can fail before the link is claimed, so a failed read leaves the link as it was (PA-03).
        let appt = AppointmentRepository::find_by_id(&self.db, row.appointment_id).await?;
        // Claim the link atomically; whoever fails to claim it was too late.
        let hash = hash(token);
        self.claim(&hash, action).await?;

        let when = appt
            .map(|a| messages::when(a.start_datetime, view.lang, view.tz.clone()))
            // RCA-DECL-1: an appointment that no longer exists has no time to show.
            .unwrap_or(String::new());
        let result = if action == LinkAction::Reschedule {
            self.request_reschedule(&row, &view, &when).await
        } else {
            self.apply_through_writeback(&row, &view, action, barrier, &hash, &when, ctx)
                .await
        };
        if result.is_err() {
            self.release(&hash).await;
        }
        result
    }

    /// Real alternative times for a reschedule, if there are any to offer.
    async fn alternatives(&self, row: &Row, view: &View) -> Option<LinkOutcome> {
        let offer = self.rebook.offer(row.appointment_id).await.ok()?;
        if offer.options.is_empty() {
            return None;
        }
        let mut o = view.out(LinkStatus::RebookOptions, String::new());
        o.options = offer
            .options
            .iter()
            .map(|s| LinkOption {
                slot_id: s.slot_id,
                starts_at: s.starts_at,
                when: messages::when(s.starts_at, view.lang, view.tz.clone()),
            })
            .collect();
        Some(o)
    }

    /// Use the link up, atomically. Whoever fails to claim it was too late.
    async fn claim(&self, hash: &str, action: LinkAction) -> Result<()> {
        let claimed = self
            .db
            .run(Stmt::new(
                format!(
                    "UPDATE reply_tokens SET consumed_at = now(), consumed_action = $2 \
                     WHERE token_hash = $1 AND NOT ({USED_UP}) AND expires_at > now()"
                ),
                [hash.to_string().into(), action.as_str().into()],
            ))
            .await?;
        if claimed.rows_affected() == 0 {
            return Err(Error::conflict("this link has already been used"));
        }
        Ok(())
    }

    /// Give the link back after a refused or failed action, so the patient can try again.
    async fn release(&self, hash: &str) {
        self.db
            .run(Stmt::new("UPDATE reply_tokens SET consumed_at = NULL, consumed_action = NULL WHERE token_hash = $1",
                [hash.to_string().into()],
            ))
            .await
            .log_error("giving a reply link back");
    }

    /// Leads to rebook options (CAP-5); until then a person finds the new time. The appointment stands.
    async fn request_reschedule(&self, row: &Row, view: &View, when: &str) -> Result<LinkOutcome> {
        crate::follow_up::ask_for_call(
            &self.db,
            row.appointment_id,
            row.person_id,
            CallReason::RescheduleRequest,
            Timestamp::now(),
        )
        .await?;
        Ok(view.out(
            LinkStatus::RescheduleRequested,
            messages::text(view.lang, Kind::NeedsStaff, when, self.help_line.as_deref()),
        ))
    }

    /// A confirm or a cancel, applied through the write-back path so a reply by link, text or API is one rule.
    #[expect(
        clippy::too_many_arguments,
        reason = "the parts of one link action as the caller holds them"
    )]
    async fn apply_through_writeback(
        &self,
        row: &Row,
        view: &View,
        action: LinkAction,
        barrier: Option<crate::models::appointment::BarrierCode>,
        hash: &str,
        when: &str,
        ctx: &UserContext,
    ) -> Result<LinkOutcome> {
        let help = self.help_line.as_deref();
        let req = ReplyRequest {
            message_id: format!("link-{hash}"),
            action: if action == LinkAction::Confirm {
                ReplyAction::Confirm
            } else {
                ReplyAction::Cancel
            },
            appointment_id: row.appointment_id,
            person_id: row.person_id,
            channel: Some("link".into()),
            barrier_code: if action == LinkAction::Cancel {
                barrier
            } else {
                None
            },
            new_slot_id: None,
            modality: None,
            received_at: None,
        };
        let r = self.writeback.apply(req, ctx).await?;
        Ok(if r.status == ReplyStatus::Applied {
            let (kind, status) = if action == LinkAction::Confirm {
                (Kind::Confirmed, LinkStatus::Confirmed)
            } else {
                (Kind::Cancelled, LinkStatus::Cancelled)
            };
            let mut o = view.out(status, messages::text(view.lang, kind, when, help));
            if action == LinkAction::Cancel {
                o.signpost = barrier.and_then(|b| messages::signpost(view.lang, b));
            }
            o
        } else if r.reject_reason.as_deref() == Some(crate::writeback::HELD_FOR_STAFF) {
            view.out(
                LinkStatus::HeldForCall,
                messages::text(view.lang, Kind::HeldForCall, when, help),
            )
        } else {
            view.out(
                LinkStatus::Rejected,
                messages::text(view.lang, Kind::Failed, "", help),
            )
        })
    }

    /// The patient chose one of the offered times. The link is used up by this tap, atomically, and given
    /// back if the move is refused (for example the slot was just taken), so the patient can pick again.
    pub async fn choose(
        &self,
        token: &str,
        slot_id: Uuid,
        ctx: &UserContext,
    ) -> Result<LinkOutcome> {
        let row = self.row(token).await?;
        let lang = self.lang(row.person_id).await?;
        let tz = messages::timezone()?;
        if row.consumed {
            return Err(Error::conflict("this link has already been used"));
        }
        if row.expires_at <= Timestamp::now() {
            return Err(Error::validation("this link has expired"));
        }
        let offer_id = self
            .rebook
            .standing_offer(row.appointment_id)
            .await?
            .ok_or_else(|| {
                Error::conflict("there are no times on offer; ask for other times again")
            })?;

        let hash = hash(token);
        let claimed = self
            .db
            .run(Stmt::new(
                format!(
                    "UPDATE reply_tokens SET consumed_at = now(), consumed_action = 'rebook' \
                     WHERE token_hash = $1 AND NOT ({USED_UP}) AND expires_at > now()"
                ),
                [hash.clone().into()],
            ))
            .await?;
        if claimed.rows_affected() == 0 {
            return Err(Error::conflict("this link has already been used"));
        }
        match self
            .rebook
            .choose(row.appointment_id, offer_id, slot_id, ctx)
            .await
        {
            Ok((_, new)) => Ok(LinkOutcome {
                status: LinkStatus::Rebooked,
                language: lang.code(),
                message: messages::text(
                    lang,
                    Kind::Rebooked,
                    &messages::when(new.start_datetime, lang, tz.clone()),
                    None,
                ),
                options: vec![],
                signpost: None,
                starts_at: Some(new.start_datetime),
                time_zone: crate::time::zone_name(&tz),
            }),
            Err(e) => {
                self
                    .db
                    .run(Stmt::new("UPDATE reply_tokens SET consumed_at = NULL, consumed_action = NULL WHERE token_hash = $1",
                        [hash.into()],
                    ))
                    .await
.log_error("giving a reply link back");
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod word_tests {
    use super::*;

    #[test]
    fn a_link_action_is_read_from_its_word_and_written_back_the_same() {
        for (word, action) in [
            ("confirm", LinkAction::Confirm),
            ("cancel", LinkAction::Cancel),
            ("reschedule", LinkAction::Reschedule),
            ("help", LinkAction::Help),
        ] {
            assert_eq!(LinkAction::parse(word), Some(action), "{word}");
            assert_eq!(action.as_str(), word);
        }
        // Anything else, in any case or with spaces, is not an action.
        for bad in ["", "Confirm", " confirm", "delete", "stop"] {
            assert_eq!(LinkAction::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn every_link_status_has_its_own_word() {
        let all = [
            (LinkStatus::Confirmed, "confirmed"),
            (LinkStatus::Cancelled, "cancelled"),
            (LinkStatus::RebookOptions, "rebook_options"),
            (LinkStatus::Rebooked, "rebooked"),
            (LinkStatus::HeldForCall, "held_for_call"),
            (LinkStatus::RescheduleRequested, "reschedule_requested"),
            (LinkStatus::NeedsConfirmation, "needs_confirmation"),
            (LinkStatus::Help, "help"),
            (LinkStatus::Rejected, "rejected"),
        ];
        for (status, word) in all {
            assert_eq!(status.as_str(), word);
            assert!(status == word);
        }
        let mut words: Vec<_> = all.iter().map(|(_, w)| *w).collect();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), all.len(), "no two statuses share a word");
    }
}
