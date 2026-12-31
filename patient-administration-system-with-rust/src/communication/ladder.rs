//! The reminder ladder (CAP-13): every appointment climbs the same steps, and a patient who stays silent
//! is escalated, whatever any score says.
//!
//! ```text
//!  T-7 days  main    "Can't come? Tell us now so someone else can have the slot"   (preferred channel)
//!  T-4 days  second  everyone with no reply action: another channel, SMS first
//!  T-3 days  call    still silent: a person phones (staff call list)
//!  T-24h     final   short nudge to everyone still booked
//! ```
//!
//! Why these times: the PAS counts a cancellation as an *early release* only with at least
//! `EARLY_RELEASE_DAYS` (3) days' notice, because a slot freed later is hard to refill. A "can't come?" at
//! T-7 and a second touch at T-4 both leave a patient time to reply and still give 3 days or more.
//!
//! **Escalation is on a reply, never on an open.** Mail apps pre-fetch images, so an "opened" is not
//! evidence of anything. The only test is whether the patient has taken an action: confirmed, asked to
//! reschedule, or used a link. An open is never recorded, and never counts for or against a patient.
//!
//! **A step runs once** (`reminder_steps` has one row per appointment per step) and is logged with its
//! channel, language and outcome, so results can be split by language and, with CAP-11, deprivation.
//! If a scan finds several steps due at once (an appointment booked late), only the latest runs and the
//! earlier ones are logged as `skipped_late`: nobody gets three reminders in a minute.
//!
//! **A step stays due until it has an outcome.** A lookup or a send that failed for a passing reason is tried again on a
//! later scan, after a growing delay, until the next step is due or it has failed too often (`failed`). A message that
//! bounces makes its step due again on another channel.
//!
//! Guardrails, all checked on every send: a touch cap per appointment, quiet hours (a held step stays due
//! and goes in the morning), STOP and opt-out (`communication::consent`), no clinical detail (the wording),
//! and the language variant of the patient's preference.

use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use jiff::Timestamp;
use patient_administration_system_domain::jsonx::set as json_set;
use std::sync::Arc;
use uuid::Uuid;

use super::CommunicationService;
use super::reminders::{MAX_FAILED_ATTEMPTS, ReminderService};
use crate::config::env;
use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::db::repositories::letter::{
    LetterRepository, delivery_channel_from_str, letter_status_from_str,
};
use crate::models::appointment::Appointment;
use crate::models::communication::{DeliveryChannel, LetterStatus};
use crate::{Error, Result};
pub use patient_administration_system_domain::communication::ladder::{
    CallOutcome, CallReason, DEFAULT_MAX_TOUCHES, DEFAULT_STEPS, Step, StepOutcome, StepSpec,
    channel_order, default_steps, due_steps, parse_steps,
};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct LadderReport {
    /// Patients told that their appointment has moved (FR-265).
    pub told_moved: usize,
    pub considered: usize,
    pub sent: usize,
    pub call_tasks: usize,
    pub skipped_replied: usize,
    pub skipped_late: usize,
    pub deferred_quiet_hours: usize,
    pub skipped_opted_out: usize,
    pub skipped_no_channel: usize,
    pub capped: usize,
    pub failed: usize,
    /// No longer booked at that time when its step came to run: nothing sent, the reason logged (TSC-2).
    pub skipped_not_booked: usize,
    /// Not sent because of a fault that may pass: still due, tried again on a later scan.
    pub kept_due: usize,
    /// Failed before and not yet due for another try (NOT-4).
    pub backing_off: usize,
    /// Another run is sending it at this moment (NFR-19).
    pub in_progress: usize,
}

enum Delivery {
    Sent {
        channel: DeliveryChannel,
        locale: String,
        letter_id: Uuid,
    },
    Deferred,
    OptedOut,
    NoChannel,
    Failed,
    /// A fault that may pass. The step stays due.
    Retry,
    BackingOff,
}

/// What `generated_letters.trigger` says of a letter this step made.
fn trigger(step: Step) -> String {
    format!("reminder_ladder:{}", step.as_str())
}

pub struct LadderService {
    db: Pool,
    communication: Arc<CommunicationService>,
    reminders: ReminderService,
    steps: Vec<StepSpec>,
    max_touches: usize,
    link_base: Option<String>,
    quiet_hours: Option<super::consent::QuietHours>,
}

impl LadderService {
    pub fn new(db: Pool, communication: Arc<CommunicationService>) -> Self {
        Self {
            reminders: ReminderService::new(db.clone(), communication.clone()),
            db,
            communication,
            steps: default_steps(),
            max_touches: DEFAULT_MAX_TOUCHES,
            link_base: None,
            quiet_hours: None,
        }
    }

    pub fn with_steps(mut self, steps: Vec<StepSpec>) -> Self {
        self.steps = steps;
        self
    }
    pub fn with_max_touches(mut self, n: usize) -> Self {
        self.max_touches = n;
        self
    }
    /// The public address of the page that serves reply links (the UI), without a trailing slash.
    pub fn with_link_base(mut self, base: Option<String>) -> Self {
        self.link_base = base
            .map(|b| b.trim_end_matches('/').to_string())
            .filter(|b| !b.is_empty());
        self
    }
    pub fn with_quiet_hours(mut self, q: Option<super::consent::QuietHours>) -> Self {
        self.quiet_hours = q;
        self.reminders = self.reminders.with_quiet_hours(q);
        self
    }

    /// From `PAS_REMINDER_STEPS`, `PAS_REMINDER_MAX_TOUCHES`, `PAS_LINK_BASE_URL`, `PAS_QUIET_HOURS`.
    pub fn from_env(db: Pool, communication: Arc<CommunicationService>) -> Result<Self> {
        let steps = parse_steps(
            env::text("PAS_REMINDER_STEPS")
                .as_deref()
                .unwrap_or(DEFAULT_STEPS),
        )?;
        let max: usize = env::count("PAS_REMINDER_MAX_TOUCHES")?;
        Ok(Self::new(db, communication)
            .with_steps(steps)
            .with_max_touches(max)
            .with_link_base(env::text("PAS_LINK_BASE_URL"))
            .with_quiet_hours(super::consent::QuietHours::from_env()?))
    }

    /// Has the patient taken an action: confirmed, asked to reschedule, or used a link? (Never "opened".) Only since
    /// the appointment was last moved: an answer about the old time is not one about the new (FR-265).
    pub async fn has_acted(&self, appointment_id: Uuid) -> Result<bool> {
        let r = self
            .db
            .one(Stmt::new("SELECT (a.confirmed_at IS NOT NULL \
                    OR EXISTS (SELECT 1 FROM inbound_texts t WHERE t.appointment_id = a.id AND t.outcome IN ('applied','needs_staff') \
                      AND t.received_at >= COALESCE(a.moved_at, '-infinity'::timestamptz)) \
                    OR EXISTS (SELECT 1 FROM reply_tokens r WHERE r.appointment_id = a.id \
                      AND r.consumed_at >= COALESCE(a.moved_at, '-infinity'::timestamptz))) AS acted \
                 FROM appointments a WHERE a.id = $1",
                [appointment_id.into()],
            ))
.await?;
        // No such appointment has had nothing done to it; an unreadable column is an error.
        Ok(r.map(|r| r.col::<bool>("acted"))
            .transpose()?
            .unwrap_or(false))
    }

    async fn logged(&self, appointment_id: Uuid) -> Result<Vec<(String, String, Option<String>)>> {
        let rows = self
            .db
            .all(Stmt::new(
                "SELECT step, outcome, channel FROM reminder_steps WHERE appointment_id = $1 AND superseded_at IS NULL",
                [appointment_id.into()],
            ))
            .await?;
        rows.iter()
            .map(|r| Ok((r.col("step")?, r.col("outcome")?, r.col("channel")?)))
            .collect()
    }

    /// Log a step's outcome, for the time `a` was read with. If the appointment has moved since, the outcome is for a time
    /// that is history, and a row would count as this step for the new one, so none is written (FR-265). The lock makes a
    /// move under way finish first, and one that comes later find the row to close.
    #[expect(
        clippy::too_many_arguments,
        reason = "one log row has this many columns; a struct would only rename them"
    )]
    async fn log(
        &self,
        a: &Appointment,
        step: Step,
        planned_for: Timestamp,
        channel: Option<DeliveryChannel>,
        locale: Option<&str>,
        outcome: StepOutcome,
        letter_id: Option<Uuid>,
    ) -> Result<()> {
        self.db
            .run(Stmt::new("INSERT INTO reminder_steps (id, appointment_id, step, planned_for, channel, locale, outcome, letter_id) \
                 SELECT $1,a.id,$3,$4,$5,$6,$7,$8 FROM appointments a WHERE a.id = $2 AND a.start_datetime = $9 FOR SHARE \
                 ON CONFLICT (appointment_id, step) WHERE superseded_at IS NULL DO NOTHING",
                [
                    Uuid::new_v4().into(),
                    a.id.into(),
                    step.as_str().into(),
                    planned_for.into(),
                    channel.map(|c| crate::db::repositories::letter::delivery_channel_to_str(c).to_string()).into(),
                    locale.map(String::from).into(),
                    outcome.as_str().into(),
                    letter_id.into(),
                    a.start_datetime.into(),
                ],
            ))
.await?;
        Ok(())
    }

    async fn deliver(
        &self,
        a: &Appointment,
        name: &str,
        step: Step,
        first_channel: Option<DeliveryChannel>,
        now: Timestamp,
    ) -> Result<Delivery> {
        // A running wording experiment may swap in another variant's template group for this appointment
        // (CAS-7): deterministic, recorded, wording only. Without one this is `name` itself.
        let name = &crate::experiments::resolve_name(&self.db, a.id, name).await?;
        let templates = self.reminders.ensure_templates_named(name).await?;
        let required = super::templates::required_locales();
        let language = crate::contact::preferred_language(&self.db, a.person_id).await?;
        let Some(template) = super::templates::choose(&templates, language.as_deref(), &required)
        else {
            return Ok(Delivery::NoChannel);
        };
        let ids: Vec<Uuid> = templates.iter().map(|t| t.id).collect();
        let so_far = LetterRepository::attempts(&self.db, a.id, &ids).await?;
        if so_far.failed >= MAX_FAILED_ATTEMPTS {
            return Ok(Delivery::Failed);
        }
        if super::reminders::backing_off(&so_far, now) {
            return Ok(Delivery::BackingOff);
        }
        let preferred = crate::contact::preferred_channel(&self.db, a.person_id)
            .await?
            .and_then(|c| delivery_channel_from_str(&c).ok());
        let order = super::bounces::order_after_bounces(
            &self.db,
            channel_order(&template.channels, preferred, step, first_channel),
            a.person_id,
            a.id,
        )
        .await?;
        let ctx = UserContext::system();

        let zone = crate::inbound::messages::timezone()?;
        let mut extra = serde_json::json!({
            "appointment": super::templates::appointment_values(a, &template.locale)?,
        });
        let (mut deferred, mut opted_out, mut retry) = (false, false, false);
        let mut link_minted = false;
        for channel in &order {
            if !self.communication.channel_ready(*channel) {
                continue;
            }
            let address = match self
                .communication
                .recipient(a.person_id, *channel, &ctx)
                .await
            {
                Ok(Some(addr)) => addr,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(target: "pas::ladder", appointment_id = %a.id, "recipient lookup failed: {e}");
                    // A record that is not there will not be there later either.
                    retry = !matches!(e, Error::NotFound(_));
                    break;
                }
            };
            if super::consent::is_opted_out(&self.db, a.person_id, *channel, Some(&address)).await?
            {
                opted_out = true;
                continue;
            }
            if super::consent::is_intrusive(*channel)
                && self
                    .quiet_hours
                    .is_some_and(|q| q.contains(now, zone.clone()))
            {
                deferred = true;
                break;
            }
            // One link per message, minted only when something is about to be sent.
            if !link_minted && let Some(base) = &self.link_base {
                let token =
                    crate::reply_links::mint(&self.db, a.id, a.person_id, a.start_datetime).await?;
                json_set(
                    &mut extra,
                    "reply_url",
                    serde_json::json!(format!(
                        "{base}/r/{token}?lang={}",
                        super::templates::link_language(&template.locale)
                    )),
                );
                link_minted = true;
            }
            match self
                .communication
                .generate_letter_for(
                    template.id,
                    a.person_id,
                    Some(a.id),
                    *channel,
                    extra.clone(),
                    &trigger(step),
                    Some(a.id.to_string()),
                    &ctx,
                )
                .await
            {
                Ok(letter) if letter.status == LetterStatus::Sent => {
                    return Ok(Delivery::Sent {
                        channel: *channel,
                        locale: template.locale.clone(),
                        letter_id: letter.id,
                    });
                }
                Ok(letter) if letter.status == LetterStatus::Failed => {
                    retry = true;
                    continue;
                }
                // It may have gone, though that could not be recorded: not sent a second time.
                Ok(_) => return Ok(Delivery::Failed),
                Err(e) => {
                    tracing::warn!(target: "pas::ladder", appointment_id = %a.id, "send failed: {e}");
                    // Refused because of the patient or the wording: this channel is no use, now or later. A pause or
                    // the quiet hours that began during the run, and any other fault, pass.
                    retry |= !matches!(
                        e,
                        Error::Conflict(_)
                            | Error::Validation(_)
                            | Error::Render(_)
                            | Error::NotFound(_)
                    ) || self.communication.held_now(*channel).await?;
                    continue;
                }
            }
        }
        Ok(if deferred {
            Delivery::Deferred
        } else if retry {
            Delivery::Retry
        } else if opted_out {
            Delivery::OptedOut
        } else {
            Delivery::NoChannel
        })
    }

    /// One pass: run the next due step of every appointment that has one.
    #[tracing::instrument(skip_all, fields(job = "ladder"))]
    pub async fn run_once(&self, now: Timestamp) -> Result<LadderReport> {
        // Paused for an incident (FR-248): no step is run or recorded, so the steps still due run on the first
        // pass after the pause is lifted.
        if super::pause::is_paused(&self.db).await? {
            tracing::warn!(target: "pas::ladder", "outgoing messages are paused; no ladder steps run");
            return Ok(LadderReport::default());
        }
        let reach = self
            .steps
            .iter()
            .map(|s| s.before)
            .max()
            .unwrap_or_else(|| crate::time::days(7));
        let appointments = AppointmentRepository::list_booked_starting_between(
            &self.db,
            now,
            crate::time::plus(now, reach)?,
        )
        .await?;
        let told = self.reminders.tell_moved(now).await?;
        let mut report = self.run_for(appointments, now).await?;
        report.told_moved = told;
        Ok(report)
    }

    /// Run the next due step of each of `appointments`, as one scan found them. Each is checked again just
    /// before its step acts, so one cancelled or moved since the scan gets no message and no call task (TSC-2). A
    /// cancelled one's step is logged as `skipped_not_booked`; a moved one's is not logged, because it is still to come
    /// for the new time (FR-265). Public so a test can hand it a stale list.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each report counter rises by one per appointment in a list already held in memory, so it stays below usize::MAX"
    )]
    pub async fn run_for(
        &self,
        appointments: Vec<Appointment>,
        now: Timestamp,
    ) -> Result<LadderReport> {
        // Without a zone no step can say when, so nothing is logged or sent (NFR-41).
        crate::inbound::messages::timezone()?;
        let mut report = LadderReport {
            considered: appointments.len(),
            ..Default::default()
        };
        let ids: Vec<Uuid> = appointments.iter().map(|a| a.id).collect();
        self.reopen_bounced(&ids).await?;
        for a in appointments {
            let logged = self.logged(a.id).await?;
            if self.unlogged(&a, &logged, now).is_empty() {
                continue;
            }
            // Two runs can meet here; the one with the claim asks again what is still to be done (NFR-19).
            let Some(claim) =
                crate::jobs::claim(&self.db, super::reminders::claim_name(a.id)).await?
            else {
                report.in_progress += 1;
                continue;
            };
            let ran = self.run_due(&a, now, &mut report).await;
            claim.release(&self.db).await;
            ran?;
        }
        Ok(report)
    }

    /// The steps of `a` that are due and have no outcome yet, earliest first.
    fn unlogged(
        &self,
        a: &Appointment,
        logged: &[(String, String, Option<String>)],
        now: Timestamp,
    ) -> Vec<(Step, Timestamp)> {
        due_steps(&self.steps, a.start_datetime, now)
            .into_iter()
            .filter(|(s, _)| !logged.iter().any(|(st, _, _)| st == s.as_str()))
            .collect()
    }

    /// A step whose message bounced did not reach the patient. Its log row is kept as history and the step is due again,
    /// on another channel (FND-46).
    async fn reopen_bounced(&self, appointments: &[Uuid]) -> Result<()> {
        self.db
            .run(Stmt::new(
                "UPDATE reminder_steps s SET superseded_at = now() FROM generated_letters g \
                 WHERE s.appointment_id = ANY($1) AND s.superseded_at IS NULL AND s.outcome = 'sent' \
                   AND g.id = s.letter_id AND g.status = 'failed'",
                [appointments.to_vec().into()],
            ))
            .await?;
        Ok(())
    }

    /// The letters this step made since the appointment was last moved, newest first, as (id, status, channel, language).
    async fn letters_of(
        &self,
        appointment_id: Uuid,
        step: Step,
    ) -> Result<Vec<(Uuid, LetterStatus, DeliveryChannel, Option<String>)>> {
        self.db
            .all(Stmt::new(
                "SELECT g.id, g.status, g.channel, g.locale FROM generated_letters g JOIN appointments a ON a.id = g.appointment_id \
                 WHERE g.appointment_id = $1 AND g.trigger = $2 AND g.created_at >= COALESCE(a.moved_at, '-infinity'::timestamptz) \
                 ORDER BY g.created_at DESC, g.id",
                [appointment_id.into(), trigger(step).into()],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok((
                    r.col("id")?,
                    letter_status_from_str(&r.col::<String>("status")?)?,
                    delivery_channel_from_str(&r.col::<String>("channel")?)?,
                    r.col("locale")?,
                ))
            })
            .collect()
    }

    /// Log an outcome that sent nothing.
    async fn note(
        &self,
        a: &Appointment,
        at: (Step, Timestamp),
        outcome: StepOutcome,
    ) -> Result<()> {
        self.log(a, at.0, at.1, None, None, outcome, None).await
    }

    /// Run the latest due step of one appointment, whose claim is held.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each report counter rises by one per appointment in a list already held in memory, so it stays below usize::MAX"
    )]
    async fn run_due(
        &self,
        a: &Appointment,
        now: Timestamp,
        report: &mut LadderReport,
    ) -> Result<()> {
        // Moved since the list was read: these steps are for the old time. The next run reads the new one (FR-265).
        if AppointmentRepository::find_by_id(&self.db, a.id)
            .await?
            .is_some_and(|held| held.start_datetime != a.start_datetime)
        {
            report.skipped_not_booked += 1;
            return Ok(());
        }
        let logged = self.logged(a.id).await?;
        let mut due = self.unlogged(a, &logged, now);
        // A message whose time had passed when the appointment was moved is not sent: the notice of the move told
        // the patient the new time. A phone call is still due, for a patient the notice did not reach.
        if let Some(moved) = AppointmentRepository::moved_at(&self.db, a.id).await? {
            for late in due.extract_if(.., |(s, at)| *s != Step::Call && *at <= moved) {
                self.note(a, late, StepOutcome::SkippedLate).await?;
                report.skipped_late += 1;
            }
        }
        let Some((&(step, planned), earlier)) = due.split_last() else {
            return Ok(());
        };
        // Earlier steps whose time has passed: tried without success, or never run because the appointment was booked late.
        for s in earlier {
            if self.letters_of(a.id, s.0).await?.is_empty() {
                self.note(a, *s, StepOutcome::SkippedLate).await?;
                report.skipped_late += 1;
            } else {
                self.note(a, *s, StepOutcome::Failed).await?;
                report.failed += 1;
            }
        }

        // The purpose is checked at the moment the step would act, not only when the scan ran (TSC-2).
        if !AppointmentRepository::still_booked_at(&self.db, a.id, a.start_datetime).await? {
            self.note(a, (step, planned), StepOutcome::SkippedNotBooked)
                .await?;
            report.skipped_not_booked += 1;
            return Ok(());
        }
        let acted = self.has_acted(a.id).await?;
        match step {
            Step::Second | Step::Call if acted => {
                self.note(a, (step, planned), StepOutcome::SkippedReplied)
                    .await?;
                report.skipped_replied += 1;
            }
            Step::Call => {
                // Already phoned about the time it had before a move: phoned again about this one.
                crate::follow_up::ask_for_call(
                    &self.db,
                    a.id,
                    a.person_id,
                    CallReason::Silent,
                    planned,
                )
                .await?;
                self.note(a, (step, planned), StepOutcome::CallTask).await?;
                report.call_tasks += 1;
            }
            _ => {
                self.send_step(a, (step, planned), &logged, now, report)
                    .await?;
            }
        }
        Ok(())
    }

    #[expect(
        clippy::arithmetic_side_effects,
        reason = "RCA-EXC-2: each report counter rises by one per appointment in a list already held in memory, so it stays below usize::MAX"
    )]
    async fn send_step(
        &self,
        a: &Appointment,
        (step, planned): (Step, Timestamp),
        logged: &[(String, String, Option<String>)],
        now: Timestamp,
        report: &mut LadderReport,
    ) -> Result<()> {
        let sent = |o: &str| o == StepOutcome::Sent.as_str();
        // A run that was cut off after it sent the message and before it logged the step.
        if let Some((letter, status, channel, locale)) = self
            .letters_of(a.id, step)
            .await?
            .into_iter()
            .find(|(_, status, _, _)| *status != LetterStatus::Failed)
        {
            // `pending`: nobody knows whether it went, so it is not sent again and not called sent.
            let outcome = if status == LetterStatus::Sent {
                StepOutcome::Sent
            } else {
                StepOutcome::Failed
            };
            return self
                .log(
                    a,
                    step,
                    planned,
                    Some(channel),
                    locale.as_deref(),
                    outcome,
                    Some(letter),
                )
                .await;
        }
        if logged.iter().filter(|(_, o, _)| sent(o)).count() >= self.max_touches {
            self.note(a, (step, planned), StepOutcome::Capped).await?;
            report.capped += 1;
            return Ok(());
        }
        let first_channel = logged
            .iter()
            .find(|(s, o, _)| s == Step::Main.as_str() && sent(o))
            .and_then(|(_, _, c)| c.as_deref())
            .and_then(|c| delivery_channel_from_str(c).ok());
        let Some(name) = step.template_name() else {
            return Ok(());
        };
        let skipped = match self.deliver(a, name, step, first_channel, now).await? {
            Delivery::Sent {
                channel,
                locale,
                letter_id,
            } => {
                report.sent += 1;
                return self
                    .log(
                        a,
                        step,
                        planned,
                        Some(channel),
                        Some(&locale),
                        StepOutcome::Sent,
                        Some(letter_id),
                    )
                    .await;
            }
            // These three stay due and are looked at again on a later scan.
            Delivery::Deferred => {
                report.deferred_quiet_hours += 1;
                return Ok(());
            }
            Delivery::Retry => {
                report.kept_due += 1;
                return Ok(());
            }
            Delivery::BackingOff => {
                report.backing_off += 1;
                return Ok(());
            }
            Delivery::OptedOut => {
                report.skipped_opted_out += 1;
                StepOutcome::SkippedOptedOut
            }
            Delivery::NoChannel => {
                report.skipped_no_channel += 1;
                StepOutcome::SkippedNoChannel
            }
            Delivery::Failed => {
                report.failed += 1;
                StepOutcome::Failed
            }
        };
        self.note(a, (step, planned), skipped).await
    }

    /// Open staff call tasks, soonest first.
    pub async fn open_calls(&self, rows: impl Into<crate::paging::Rows>) -> Result<Vec<OpenCall>> {
        let rows = rows.into();
        let rows = self
            .db
            .all(Stmt::new("SELECT t.id, t.appointment_id, t.person_id, t.reason, t.due_at, a.start_datetime FROM staff_call_tasks t \
                 JOIN appointments a ON a.id = t.appointment_id WHERE t.handled_at IS NULL ORDER BY a.start_datetime, t.due_at, t.id LIMIT $1 OFFSET $2",
                [rows.fetch()?.into(), rows.offset()?.into()],
            ))
.await?;
        rows.iter()
            .map(|r| {
                Ok(OpenCall {
                    id: r.col("id")?,
                    appointment_id: r.col("appointment_id")?,
                    person_id: r.col("person_id")?,
                    reason: r.col("reason")?,
                    due_at: r.col("due_at")?,
                    appointment_start: r.col("start_datetime")?,
                })
            })
            .collect()
    }

    /// A person phoned: record what happened. Returns false when the task was not open.
    pub async fn complete_call(&self, id: Uuid, outcome: &str, ctx: &UserContext) -> Result<bool> {
        let outcome: CallOutcome = outcome.parse().map_err(|_| {
            Error::validation("outcome must be reached, no_answer, declined_help or wrong_number")
        })?;
        let txn = self.db.begin_txn().await?;
        let Some(row) = txn
            .one(Stmt::new(
                "UPDATE staff_call_tasks SET handled_at = now(), handled_by = $3, call_outcome = $2 \
                 WHERE id = $1 AND handled_at IS NULL RETURNING appointment_id, reason",
                [id.into(), outcome.as_str().into(), ctx.user_id.clone().into()],
            ))
            .await?
        else {
            return Ok(false);
        };
        let appointment: Uuid = row.col("appointment_id")?;
        let reason: String = row.col("reason")?;
        AuditLogRepository::log(
            &txn,
            "appointment",
            appointment,
            "staff_call_completed",
            None,
            Some(
                serde_json::json!({ "task_id": id, "reason": reason, "outcome": outcome.as_str() }),
            ),
            ctx,
        )
        .await?;
        txn.commit().await?;
        Ok(true)
    }
}

/// A patient the ladder could not reach, for a person to phone (`GET /api/staff-call-tasks/open`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct OpenCall {
    pub id: Uuid,
    pub appointment_id: Uuid,
    pub person_id: Uuid,
    pub reason: String,
    pub due_at: Timestamp,
    pub appointment_start: Timestamp,
}
