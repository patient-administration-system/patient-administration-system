//! Non-emergency transport booked from a confirmed appointment (CAP-15).
//!
//! When an appointment is confirmed, an eligible patient who has consented gets a ride requested through a
//! transport coordinator's interface ([`TransportClient`]). The rules:
//!
//! - **Eligibility is recorded by staff**, with who and on what basis. The PAS never infers it.
//! - **Consent to share the pick-up address is explicit** and its lawful basis recorded. Without it, no
//!   ride is requested and no address is read.
//! - **The address is not stored.** It is read from person-service when the ride is requested and sent to
//!   the provider with the appointment times and a booking reference, and nothing else: no name, no
//!   service, no clinical detail (see [`TransportRequest`]).
//! - **A ride is for a visit in person.** None is requested for one by phone or video, and turning the visit into one
//!   cancels the ride. If a clinician then refuses the change, the background run asks for a ride again (FND-108).
//! - **A ride is requested only after confirmation.** Cancelling (or rebooking, which cancels the old
//!   appointment) cancels the ride; the new appointment gets its own ride when it is confirmed.
//! - **A request that is cut off is not lost.** [`TransportService::settle`] runs every few minutes, and asks again,
//!   asks for what was never asked, and cancels what should have been cancelled (FND-85).
//! - **A provider failure never undoes the appointment.** The booking is marked `failed` and the patient goes
//!   on the staff call list.
//! - **No provider, no ride (PA-01).** With no provider configured (the default: `PAS_TRANSPORT_PROVIDER`
//!   unset or `none`) the booking is `no_provider`: no reference, no pick-up window, no address read. Staff see
//!   it at `GET /api/transport/not-booked` and on their home page, and arrange the ride themselves. The
//!   [`LoggingTransportClient`], which makes a ride up, runs only when `PAS_TRANSPORT_PROVIDER=demo` says so.
//!   The rides it made up before this rule are `unconfirmed` (migration 75), each upcoming one with a call task.
//!
//! Not built: the real provider (none is chosen), and telling the patient the pick-up window in a message.
//! The window is recorded on the booking and readable at `GET /api/appointments/{id}/transport`.

use crate::communication::ladder::CallReason;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Pool, Stmt, Transact};
use std::sync::Arc;

use async_trait::async_trait;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::config::env;
use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::audit::{AuditLogRepository, UserContext};
use crate::error::LogErr;
use crate::models::appointment::{Appointment, AppointmentStatus, Modality};
use crate::upstream::{PersonClient, UserContext as UpstreamUserContext};
use crate::{Error, Result};

/// Everything the provider is told. Deliberately this and nothing more: a test pins the field names.
#[derive(Debug, Clone, Serialize)]
pub struct TransportRequest {
    /// Our booking id; the provider's only handle on the ride, and not the patient's or appointment's id.
    pub reference: Uuid,
    pub pickup_address: String,
    pub destination: String,
    pub appointment_start: Timestamp,
    pub appointment_end: Timestamp,
}

#[derive(Debug, Clone)]
pub struct TransportConfirmation {
    pub provider_ref: String,
    pub window_start: Timestamp,
    pub window_end: Timestamp,
}

/// A provider's interface. A request can be cut off before its answer is recorded, and is then sent again with the same
/// `reference`: the provider must answer with the ride it already has for it, and never send two (FND-85). Cancelling a
/// ride that is already cancelled succeeds.
#[async_trait]
pub trait TransportClient: Send + Sync {
    async fn book(&self, req: &TransportRequest) -> Result<TransportConfirmation>;
    async fn cancel(&self, provider_ref: &str) -> Result<()>;
}

/// For demonstrations only (`PAS_TRANSPORT_PROVIDER=demo`): logs that a ride would be requested (never the
/// address) and returns a made-up reference and window, so a demonstration shows a booked ride. Never the
/// default: a ride nobody was asked for must not look booked (PA-01).
pub struct LoggingTransportClient;

#[async_trait]
impl TransportClient for LoggingTransportClient {
    async fn book(&self, req: &TransportRequest) -> Result<TransportConfirmation> {
        tracing::info!(target: "pas::transport", reference = %req.reference, "transport would be requested (no provider configured)");
        Ok(TransportConfirmation {
            provider_ref: format!("stub-{}", req.reference),
            window_start: crate::time::minus(req.appointment_start, SignedDuration::from_mins(90))?,
            window_end: crate::time::minus(req.appointment_start, SignedDuration::from_mins(60))?,
        })
    }
    async fn cancel(&self, provider_ref: &str) -> Result<()> {
        tracing::info!(target: "pas::transport", provider_ref, "transport would be cancelled");
        Ok(())
    }
}

/// The client `PAS_TRANSPORT_PROVIDER` names (PA-01): `demo` is the [`LoggingTransportClient`], which makes
/// rides up for a demonstration; unset, empty or `none` is no provider. Any other name was refused at
/// start-up; one that got here is no provider too, so a typo can never make rides look booked. Each choice is logged at start-up.
pub fn client_named(name: Option<&str>) -> Option<Arc<dyn TransportClient>> {
    match name.map(|n| n.trim().to_lowercase()).as_deref() {
        Some("demo") => {
            tracing::warn!(target: "pas::transport", "transport provider: demo (rides are made up and look booked; never use this with patients)");
            Some(Arc::new(LoggingTransportClient))
        }
        None | Some("" | "none") => {
            tracing::warn!(target: "pas::transport", "no transport provider is configured: eligible patients' rides are not booked, and staff arrange them (GET /api/transport/not-booked)");
            None
        }
        Some(other) => {
            tracing::warn!(target: "pas::transport", "PAS_TRANSPORT_PROVIDER={other:?} is not recognised: no transport provider, so rides are not booked");
            None
        }
    }
}

/// The address to collect a person from, or to write to them at, on one line. `None` when the record has none that
/// is current and says the street: a town and a postcode alone would lose the letter without a word (FR-111).
pub fn pickup_address(person: &crate::upstream::Person) -> Option<String> {
    use crate::communication::{contact_points::today, postal};
    postal::choose(person.data.get("addresses")?, today())
        .filter(postal::Postal::has_street)
        .map(|a| a.one_line())
}

crate::string_enum! {
    /// Where a transport booking has got to.
    pub enum BookingStatus {
        Requested = "requested",
        Booked = "booked",
        Cancelled = "cancelled",
        Failed = "failed",
        /// No transport provider is configured, so no ride was asked for: staff arrange it (PA-01).
        NoProvider = "no_provider",
        /// Made up by the stand-in client before PA-01: no provider was asked, whatever the reference says.
        Unconfirmed = "unconfirmed",
    }
}

impl BookingStatus {
    /// An open booking: the appointment has its one ride, or its one reason for having none.
    pub fn is_open(self) -> bool {
        matches!(
            self,
            Self::Requested | Self::Booked | Self::NoProvider | Self::Unconfirmed
        )
    }
}

crate::string_enum! {
    /// Why an upcoming appointment has no booked ride.
    pub enum NoRide {
        NoProvider = "no_provider",
        Unconfirmed = "unconfirmed",
        Failed = "failed",
        /// Asked for some time ago, with no answer recorded.
        Requested = "requested",
        /// The patient is eligible and has confirmed, and no ride was asked for.
        NotAsked = "not_asked",
    }
}

/// An upcoming appointment whose ride nobody booked (PA-01). Staff arrange these by hand.
#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct NotBooked {
    /// The booking that did not work out, if there was one.
    #[schema(required = true)]
    pub booking_id: Option<Uuid>,
    pub appointment_id: Uuid,
    pub person_id: Uuid,
    pub appointment_start: Timestamp,
    pub status: NoRide,
}

/// What a run of [`TransportService::settle`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Settled {
    /// Rides asked for, or asked for again.
    pub asked: usize,
    /// Rides cancelled whose appointment was cancelled or moved.
    pub cancelled: usize,
}

/// How long a request may wait for its answer before it counts as cut off: longer than any call to a provider or to
/// person-service takes.
const CUT_OFF_MINUTES: i32 = 10;

/// The most bookings one run settles of each kind. The rest wait for the next run.
const SETTLE_AT_ONCE: i64 = 100;

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Booking {
    pub id: Uuid,
    pub appointment_id: Uuid,
    pub status: BookingStatus,
    #[schema(required = true)]
    pub provider_ref: Option<String>,
    #[schema(required = true)]
    pub window_start: Option<Timestamp>,
    #[schema(required = true)]
    pub window_end: Option<Timestamp>,
    #[schema(required = true)]
    pub last_error: Option<String>,
}

pub struct TransportService {
    db: Pool,
    /// `None`: no provider is configured, so no ride is ever booked (PA-01).
    client: Option<Arc<dyn TransportClient>>,
    person_client: Option<Arc<dyn PersonClient>>,
}

impl TransportService {
    pub fn new(db: Pool, client: Option<Arc<dyn TransportClient>>) -> Self {
        Self {
            db,
            client,
            person_client: None,
        }
    }

    pub fn with_person_client(&self, p: Arc<dyn PersonClient>) -> Self {
        Self {
            db: self.db.clone(),
            client: self.client.clone(),
            person_client: Some(p),
        }
    }

    pub fn with_client(&self, c: Arc<dyn TransportClient>) -> Self {
        Self {
            db: self.db.clone(),
            client: Some(c),
            person_client: self.person_client.clone(),
        }
    }

    fn destination() -> String {
        env::text("PAS_CLINIC_ADDRESS").unwrap_or_else(|| "the clinic".into())
    }

    fn need(v: &str, what: &str) -> Result<String> {
        let v = v.trim();
        if v.is_empty() {
            return Err(Error::validation(format!("{what} must not be empty")));
        }
        Ok(v.to_string())
    }

    // --- staff and patient decisions ---------------------------------------------------------

    pub async fn set_eligible(
        &self,
        person: Uuid,
        eligible_by: &str,
        basis: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        let (by, basis) = (
            Self::need(eligible_by, "eligible_by")?,
            Self::need(basis, "basis")?,
        );
        let ctx = ctx.clone();
        self.db
            .in_txn::<_, ()>(|txn| {
                Box::pin(async move {
                    txn.run(Stmt::new(
                        "INSERT INTO transport_eligibility (person_id, eligible_by, basis) VALUES ($1,$2,$3) \
                         ON CONFLICT (person_id) DO UPDATE SET eligible_by = $2, basis = $3, recorded_at = now()",
                        [person.into(), by.clone().into(), basis.clone().into()],
                    ))
                    .await?;
                    AuditLogRepository::log(
                        txn,
                        "patient",
                        person,
                        "transport_eligibility_recorded",
                        None,
                        Some(serde_json::json!({ "eligible_by": by, "basis": basis })),
                        &ctx,
                    )
                    .await
                })
            })
            .await
    }

    pub async fn withdraw_eligible(&self, person: Uuid, ctx: &UserContext) -> Result<()> {
        self.take_back(
            "DELETE FROM transport_eligibility WHERE person_id = $1",
            "transport_eligibility_withdrawn",
            person,
            ctx,
        )
        .await
    }

    pub async fn record_consent(
        &self,
        person: Uuid,
        recorded_by: &str,
        basis: &str,
        ctx: &UserContext,
    ) -> Result<()> {
        let (by, basis) = (
            Self::need(recorded_by, "recorded_by")?,
            Self::need(basis, "basis")?,
        );
        let ctx = ctx.clone();
        self.db
            .in_txn::<_, ()>(|txn| {
                Box::pin(async move {
                    txn.run(Stmt::new(
                        "INSERT INTO transport_consents (person_id, recorded_by, basis) VALUES ($1,$2,$3) \
                         ON CONFLICT (person_id) DO UPDATE SET recorded_by = $2, basis = $3, recorded_at = now(), withdrawn_at = NULL",
                        [person.into(), by.clone().into(), basis.clone().into()],
                    ))
                    .await?;
                    AuditLogRepository::log(
                        txn,
                        "patient",
                        person,
                        "transport_consent_recorded",
                        None,
                        Some(serde_json::json!({ "recorded_by": by, "basis": basis })),
                        &ctx,
                    )
                    .await
                })
            })
            .await
    }

    pub async fn withdraw_consent(&self, person: Uuid, ctx: &UserContext) -> Result<()> {
        // The row stays, so that a merge with an older record of theirs knows of the withdrawal (FND-157).
        self.take_back(
            "UPDATE transport_consents SET withdrawn_at = now() WHERE person_id = $1 AND withdrawn_at IS NULL",
            "transport_consent_withdrawn",
            person,
            ctx,
        )
        .await
    }

    async fn take_back(
        &self,
        how: &'static str,
        action: &'static str,
        person: Uuid,
        ctx: &UserContext,
    ) -> Result<()> {
        let ctx = ctx.clone();
        self.db
            .in_txn::<_, ()>(|txn| {
                Box::pin(async move {
                    let r = txn.run(Stmt::new(how, [person.into()])).await?;
                    if r.rows_affected() == 0 {
                        return Err(Error::not_found("nothing recorded for that patient"));
                    }
                    AuditLogRepository::log(txn, "patient", person, action, None, None, &ctx).await
                })
            })
            .await
    }

    /// Whether staff say the patient is eligible, and the patient agrees, now.
    async fn agreed(&self, person: Uuid) -> Result<bool> {
        Ok(self
            .db
            .one(Stmt::new(
                "SELECT 1 AS ok FROM transport_eligibility e JOIN transport_consents c ON c.person_id = e.person_id \
                 WHERE e.person_id = $1 AND c.withdrawn_at IS NULL",
                [person.into()],
            ))
            .await?
            .is_some())
    }

    // --- the ride -----------------------------------------------------------------------------

    pub async fn booking_for(&self, appointment_id: Uuid) -> Result<Option<Booking>> {
        let r = self
            .db
            .one(Stmt::new("SELECT id, appointment_id, status, provider_ref, window_start, window_end, last_error \
                 FROM transport_bookings WHERE appointment_id = $1 ORDER BY created_at DESC LIMIT 1",
                [appointment_id.into()],
            ))
.await?;
        r.map(|r| {
            Ok(Booking {
                id: r.col("id")?,
                appointment_id: r.col("appointment_id")?,
                status: r.col::<String>("status")?.parse()?,
                provider_ref: r.col("provider_ref")?,
                window_start: r.col("window_start")?,
                window_end: r.col("window_end")?,
                last_error: r.col("last_error")?,
            })
        })
        .transpose()
    }

    async fn call_task(&self, appt: Uuid, person: Uuid) {
        crate::follow_up::ask_for_call(
            &self.db,
            appt,
            person,
            CallReason::TransportFailed,
            Timestamp::now(),
        )
        .await
        .log_error("call task for a failed transport booking");
    }

    async fn set_status(&self, id: Uuid, status: BookingStatus, error: Option<&str>) -> Result<()> {
        self.db
            .run(Stmt::new("UPDATE transport_bookings SET status = $2, last_error = $3, updated_at = now() WHERE id = $1",
                [id.into(), status.as_str().into(), error.map(String::from).into()],
            ))
.await?;
        Ok(())
    }

    async fn claim_requested(&self, appointment_id: Uuid, person_id: Uuid) -> Result<Option<Uuid>> {
        let id = Uuid::new_v4();
        self.db
            .in_txn::<_, Option<Uuid>>(|txn| {
                Box::pin(async move {
                    let row = txn
                        .one(Stmt::new(
                            "SELECT status = 'booked' AND confirmed_at IS NOT NULL AS ready \
                             FROM appointments WHERE id = $1 FOR SHARE",
                            [appointment_id.into()],
                        ))
                        .await?;
                    let ready = row
                        .and_then(|r| r.col::<Option<bool>>("ready").ok().flatten())
                        .unwrap_or(false);
                    if !ready {
                        return Ok(None);
                    }
                    let claimed = txn
                        .run(Stmt::new(
                            "INSERT INTO transport_bookings (id, appointment_id, person_id, status) \
                             VALUES ($1,$2,$3,'requested') ON CONFLICT DO NOTHING",
                            [id.into(), appointment_id.into(), person_id.into()],
                        ))
                        .await?;
                    Ok((claimed.rows_affected() > 0).then_some(id))
                })
            })
            .await
    }

    async fn is_still_requested(&self, id: Uuid) -> Result<bool> {
        let row = self
            .db
            .one(Stmt::new(
                "SELECT status FROM transport_bookings WHERE id = $1",
                [id.into()],
            ))
            .await?;
        Ok(row
            .and_then(|r| r.col::<String>("status").ok())
            .is_some_and(|s| s == BookingStatus::Requested.as_str()))
    }

    async fn fail_if_still_requested(
        &self,
        id: Uuid,
        appointment_id: Uuid,
        person_id: Uuid,
        error: &str,
    ) -> Result<()> {
        let res = self
            .db
            .run(Stmt::new(
                "UPDATE transport_bookings SET status = 'failed', last_error = $2, updated_at = now() \
                 WHERE id = $1 AND status = 'requested'",
                [id.into(), error.into()],
            ))
            .await?;
        if res.rows_affected() > 0 {
            self.call_task(appointment_id, person_id).await;
            return Ok(());
        }
        // Cancelled meanwhile. The answer is known, so nobody has to ring about it.
        self.db
            .run(Stmt::new(
                "UPDATE transport_bookings SET last_error = $2 \
                 WHERE id = $1 AND status = 'cancelled' AND provider_ref IS NULL",
                [id.into(), error.into()],
            ))
            .await?;
        Ok(())
    }

    async fn complete_booked_or_cancel(
        &self,
        id: Uuid,
        appointment_id: Uuid,
        person_id: Uuid,
        c: TransportConfirmation,
        client: &dyn TransportClient,
    ) -> Result<()> {
        let provider_ref = c.provider_ref.clone();
        let needs_cancel = self
            .db
            .in_txn::<_, bool>(|txn| {
                Box::pin(async move {
                    let Some(row) = txn
                        .one(Stmt::new(
                            "SELECT status FROM transport_bookings WHERE id = $1 FOR UPDATE",
                            [id.into()],
                        ))
                        .await?
                    else {
                        return Ok(false);
                    };
                    let status: String = row.col("status")?;
                    if status == BookingStatus::Cancelled.as_str() {
                        // Cancelled while provider booking was in flight: record the provider
                        // reference and leave status cancelled, then cancel with the provider.
                        txn.run(Stmt::new(
                            "UPDATE transport_bookings SET provider_ref = $2, window_start = $3, \
                             window_end = $4, updated_at = now() WHERE id = $1",
                            [
                                id.into(),
                                c.provider_ref.into(),
                                c.window_start.into(),
                                c.window_end.into(),
                            ],
                        ))
                        .await?;
                        return Ok(true);
                    }
                    if status != BookingStatus::Requested.as_str() {
                        return Ok(false);
                    }
                    txn.run(Stmt::new(
                        "UPDATE transport_bookings SET status = 'booked', provider_ref = $2, \
                         window_start = $3, window_end = $4, updated_at = now() WHERE id = $1",
                        [
                            id.into(),
                            c.provider_ref.into(),
                            c.window_start.into(),
                            c.window_end.into(),
                        ],
                    ))
                    .await?;
                    AuditLogRepository::log(
                        txn,
                        "appointment",
                        appointment_id,
                        "transport_booked",
                        None,
                        Some(serde_json::json!({ "booking_id": id })),
                        &UserContext::system(),
                    )
                    .await?;
                    Ok(false)
                })
            })
            .await?;
        if needs_cancel {
            self.cancel_provider_booking(
                id,
                appointment_id,
                person_id,
                Some(provider_ref.as_str()),
                Some(client),
                false,
            )
            .await?;
        }
        Ok(())
    }

    async fn cancel_provider_booking(
        &self,
        booking_id: Uuid,
        appointment_id: Uuid,
        person_id: Uuid,
        provider_ref: Option<&str>,
        client: Option<&dyn TransportClient>,
        record_audit_on_ok: bool,
    ) -> Result<()> {
        let cancelled = match (provider_ref, client) {
            (Some(reference), Some(c)) => c.cancel(reference).await,
            (Some(_), None) => Err(Error::upstream("no transport provider is configured")),
            (None, _) => Ok(()),
        };
        match cancelled {
            Ok(()) => {
                if record_audit_on_ok {
                    self.db
                        .in_txn::<_, ()>(|txn| {
                            Box::pin(async move {
                                txn.run(Stmt::new(
                                    "UPDATE transport_bookings SET status = 'cancelled', last_error = NULL, \
                                     updated_at = now() WHERE id = $1",
                                    [booking_id.into()],
                                ))
                                .await?;
                                AuditLogRepository::log(
                                    txn,
                                    "appointment",
                                    appointment_id,
                                    "transport_cancelled",
                                    None,
                                    Some(serde_json::json!({ "booking_id": booking_id })),
                                    &UserContext::system(),
                                )
                                .await
                            })
                        })
                        .await?;
                }
            }
            Err(e) => {
                tracing::warn!(target: "pas::transport", booking_id = %booking_id, "provider would not cancel: {e}");
                self.set_status(
                    booking_id,
                    BookingStatus::Failed,
                    Some("the transport provider could not cancel the ride"),
                )
                .await?;
                self.call_task(appointment_id, person_id).await;
            }
        }
        Ok(())
    }

    /// An appointment was confirmed: request a ride if the patient is eligible and has consented. Does
    /// nothing, and reads no address, otherwise. A provider failure is recorded, not raised.
    pub async fn on_confirmed(&self, appointment_id: Uuid) -> Result<()> {
        let Some(appt) = AppointmentRepository::find_by_id(&self.db, appointment_id).await? else {
            return Ok(());
        };
        if appt.status != AppointmentStatus::Booked
            || appt.confirmed_at.is_none()
            || appt.modality != Modality::InPerson
        {
            return Ok(());
        }
        if !self.agreed(appt.person_id).await? {
            return Ok(());
        }
        if let Some(b) = self.booking_for(appointment_id).await?
            && b.status.is_open()
        {
            return Ok(());
        }
        let Some(client) = &self.client else {
            return self.no_provider(appointment_id, appt.person_id).await;
        };
        let Some(people) = &self.person_client else {
            return Ok(());
        };
        let Some(id) = self.claim_requested(appointment_id, appt.person_id).await? else {
            return Ok(());
        };
        self.ask(id, &appt, client.as_ref(), people.as_ref()).await
    }

    /// Ask the provider for the ride `id`, which is `requested`, and record the answer.
    async fn ask(
        &self,
        id: Uuid,
        appt: &Appointment,
        client: &dyn TransportClient,
        people: &dyn PersonClient,
    ) -> Result<()> {
        let appointment_id = appt.id;
        let ctx = UpstreamUserContext {
            user_id: Some("system".into()),
            user_ip: None,
            user_agent: None,
        };
        let address = match people.get(appt.person_id, &ctx).await {
            Ok(p) => pickup_address(&p),
            Err(e) => {
                // Keep raw upstream error text in internal logs only (NFR-18, NFR-33).
                tracing::warn!(target: "pas::transport", booking_id = %id, "person lookup failed: {e}");
                return self
                    .fail_if_still_requested(
                        id,
                        appointment_id,
                        appt.person_id,
                        "could not read pick-up address",
                    )
                    .await;
            }
        };
        let Some(address) = address else {
            return self
                .fail_if_still_requested(
                    id,
                    appointment_id,
                    appt.person_id,
                    "no pick-up address on record",
                )
                .await;
        };
        if !self.is_still_requested(id).await? {
            return Ok(());
        }
        let req = TransportRequest {
            reference: id,
            pickup_address: address,
            destination: Self::destination(),
            appointment_start: appt.start_datetime,
            appointment_end: appt.end_datetime,
        };
        // The address leaves now, whatever the provider answers, so it is written down first (FR-239).
        self.db
            .run(Stmt::new(
                "UPDATE transport_bookings SET asked_at = now() WHERE id = $1",
                [id.into()],
            ))
            .await?;
        match client.book(&req).await {
            Ok(c) => {
                self.complete_booked_or_cancel(id, appointment_id, appt.person_id, c, client)
                    .await
            }
            Err(e) => {
                // The provider's error text could echo the request; keep only a fixed description.
                tracing::warn!(target: "pas::transport", booking_id = %id, "provider refused the ride: {e}");
                self.fail_if_still_requested(
                    id,
                    appointment_id,
                    appt.person_id,
                    "the transport provider could not book the ride",
                )
                .await
            }
        }
    }

    /// The background run (FND-85): finish what a crash or a restart cut off. Confirming and cancelling ask the provider
    /// after their own transaction, so neither can be lost for good. Several copies of the server may run it at once.
    pub async fn settle(&self) -> Result<Settled> {
        let mut done = Settled::default();
        for id in self.rides_to_cancel().await? {
            self.on_cancelled(id).await?;
            done.cancelled = crate::arith::add("rides cancelled", done.cancelled, 1)?;
        }
        self.tell_staff_of_unknown_rides().await?;
        for (id, appointment_id) in self.take_cut_off().await? {
            self.ask_again(id, appointment_id).await?;
            done.asked = crate::arith::add("rides asked for", done.asked, 1)?;
        }
        for id in self.never_asked().await? {
            self.on_confirmed(id).await?;
            done.asked = crate::arith::add("rides asked for", done.asked, 1)?;
        }
        Ok(done)
    }

    /// Appointments with a ride that were cancelled, moved after the ride was booked, or turned into a phone or video
    /// visit (FND-108).
    async fn rides_to_cancel(&self) -> Result<Vec<Uuid>> {
        self.db
            .all(Stmt::new(
                "SELECT b.appointment_id FROM transport_bookings b JOIN appointments a ON a.id = b.appointment_id \
                 WHERE b.status IN ('requested','booked','no_provider','unconfirmed') \
                   AND b.updated_at < now() - make_interval(mins => $1::int) \
                   AND a.start_datetime > now() \
                   AND (a.status = 'cancelled' OR a.deleted_at IS NOT NULL OR a.moved_at > b.created_at \
                     OR a.modality <> 'in_person') \
                 ORDER BY a.start_datetime, b.id LIMIT $2",
                [CUT_OFF_MINUTES.into(), SETTLE_AT_ONCE.into()],
            ))
            .await?
            .iter()
            .map(|r| r.col("appointment_id"))
            .collect()
    }

    /// A ride asked for, whose appointment was cancelled before the answer was recorded: the provider may have it, and
    /// only its reference could cancel it. A person is asked to ring.
    async fn tell_staff_of_unknown_rides(&self) -> Result<()> {
        let rows = self
            .db
            .all(Stmt::new(
                "UPDATE transport_bookings SET status = 'failed', updated_at = now(), \
                   last_error = 'cancelled before the provider answered: it may still have the ride' \
                 WHERE id IN (SELECT b.id FROM transport_bookings b JOIN appointments a ON a.id = b.appointment_id \
                   WHERE b.status = 'cancelled' AND b.asked_at IS NOT NULL AND b.provider_ref IS NULL \
                     AND b.last_error IS NULL \
                     AND b.updated_at < now() - make_interval(mins => $1::int) AND a.start_datetime > now() \
                   ORDER BY a.start_datetime, b.id LIMIT $2) \
                   AND status = 'cancelled' RETURNING appointment_id, person_id",
                [CUT_OFF_MINUTES.into(), SETTLE_AT_ONCE.into()],
            ))
            .await?;
        for r in &rows {
            self.call_task(r.col("appointment_id")?, r.col("person_id")?)
                .await;
        }
        Ok(())
    }

    /// Requests with no answer, for an appointment still booked. Taking one gives it a new time, so that no other copy
    /// of the server takes it too.
    async fn take_cut_off(&self) -> Result<Vec<(Uuid, Uuid)>> {
        self.db
            .all(Stmt::new(
                "UPDATE transport_bookings SET updated_at = now() \
                 WHERE id IN (SELECT b.id FROM transport_bookings b JOIN appointments a ON a.id = b.appointment_id \
                   WHERE b.status = 'requested' AND b.updated_at < now() - make_interval(mins => $1::int) \
                     AND a.status = 'booked' AND a.deleted_at IS NULL AND a.start_datetime > now() \
                     AND a.modality = 'in_person' \
                   ORDER BY a.start_datetime, b.id LIMIT $2 FOR UPDATE OF b SKIP LOCKED) \
                 RETURNING id, appointment_id",
                [CUT_OFF_MINUTES.into(), SETTLE_AT_ONCE.into()],
            ))
            .await?
            .iter()
            .map(|r| Ok((r.col("id")?, r.col("appointment_id")?)))
            .collect()
    }

    /// Ask again for a ride whose answer was never recorded, unless the patient has withdrawn since.
    async fn ask_again(&self, id: Uuid, appointment_id: Uuid) -> Result<()> {
        let Some(appt) = AppointmentRepository::find_by_id(&self.db, appointment_id).await? else {
            return Ok(());
        };
        let person = appt.person_id;
        let agreed = self.agreed(person).await?;
        match (&self.client, &self.person_client) {
            (Some(client), Some(people)) if agreed => {
                self.ask(id, &appt, client.as_ref(), people.as_ref()).await
            }
            _ => {
                let why = "the request was cut off, and can no longer be sent again";
                self.fail_if_still_requested(id, appointment_id, person, why)
                    .await
            }
        }
    }

    /// Confirmed appointments of eligible patients who have consented, for which no ride was ever asked.
    async fn never_asked(&self) -> Result<Vec<Uuid>> {
        self.db
            .all(Stmt::new(
                "SELECT a.id FROM appointments a \
                 JOIN transport_eligibility e ON e.person_id = a.person_id \
                 JOIN transport_consents c ON c.person_id = a.person_id AND c.withdrawn_at IS NULL \
                 WHERE a.status = 'booked' AND a.confirmed_at IS NOT NULL AND a.deleted_at IS NULL \
                   AND a.start_datetime > now() AND a.modality = 'in_person' \
                   AND NOT EXISTS (SELECT 1 FROM transport_bookings b WHERE b.appointment_id = a.id \
                                   AND b.status <> 'cancelled') \
                 ORDER BY a.start_datetime, a.id LIMIT $1",
                [SETTLE_AT_ONCE.into()],
            ))
            .await?
            .iter()
            .map(|r| r.col("id"))
            .collect()
    }

    /// No provider is configured: record that the ride was not booked, once, reading no address.
    async fn no_provider(&self, appointment_id: Uuid, person: Uuid) -> Result<()> {
        let id = Uuid::new_v4();
        let inserted = self
            .db
            .in_txn::<_, bool>(|txn| {
                Box::pin(async move {
                    let row = txn
                        .one(Stmt::new(
                            "SELECT status = 'booked' AND confirmed_at IS NOT NULL AS ready \
                             FROM appointments WHERE id = $1 FOR SHARE",
                            [appointment_id.into()],
                        ))
                        .await?;
                    let ready = row
                        .and_then(|r| r.col::<Option<bool>>("ready").ok().flatten())
                        .unwrap_or(false);
                    if !ready {
                        return Ok(false);
                    }
                    let claimed = txn
                        .run(Stmt::new(
                            "INSERT INTO transport_bookings (id, appointment_id, person_id, status, last_error) \
                             VALUES ($1,$2,$3,'no_provider','no transport provider is configured') ON CONFLICT DO NOTHING",
                            [id.into(), appointment_id.into(), person.into()],
                        ))
                        .await?;
                    if claimed.rows_affected() == 0 {
                        return Ok(false);
                    }
                    AuditLogRepository::log(
                        txn,
                        "appointment",
                        appointment_id,
                        "transport_not_booked",
                        None,
                        Some(serde_json::json!({ "booking_id": id, "reason": "no_provider" })),
                        &UserContext::system(),
                    )
                    .await?;
                    Ok(true)
                })
            })
            .await?;
        if inserted {
            tracing::warn!(target: "pas::transport", booking_id = %id, "no transport provider is configured: the ride was not booked; staff must arrange it");
        }
        Ok(())
    }

    /// Is a provider configured? `false` means every eligible patient's ride is arranged by hand.
    pub fn has_provider(&self) -> bool {
        self.client.is_some()
    }

    /// Upcoming appointments, still booked, whose ride nobody booked (PA-01), soonest first: no provider, a failure, a
    /// request with no answer, or, for a patient who is eligible and has confirmed, no request at all (FND-85). That
    /// last one includes a patient who has not consented to share an address, whose ride only a person can arrange.
    pub async fn not_booked(&self, rows: crate::paging::Rows) -> Result<Vec<NotBooked>> {
        self.db
            .all(Stmt::new(
                "SELECT b.id, a.id AS appointment_id, a.person_id, a.start_datetime, \
                   CASE WHEN b.id IS NULL OR b.status = 'cancelled' THEN 'not_asked' ELSE b.status END AS status \
                 FROM appointments a LEFT JOIN LATERAL (SELECT t.id, t.status, t.updated_at FROM transport_bookings t \
                   WHERE t.appointment_id = a.id ORDER BY t.created_at DESC, t.id LIMIT 1) b ON true \
                 WHERE a.status = 'booked' AND a.deleted_at IS NULL AND a.start_datetime > now() \
                   AND a.modality = 'in_person' AND (b.status IN ('no_provider','unconfirmed','failed') \
                     OR (b.status = 'requested' AND b.updated_at < now() - make_interval(mins => $3::int)) \
                     OR ((b.id IS NULL OR b.status = 'cancelled') AND a.confirmed_at IS NOT NULL \
                       AND EXISTS (SELECT 1 FROM transport_eligibility e WHERE e.person_id = a.person_id))) \
                 ORDER BY a.start_datetime, a.id LIMIT $1 OFFSET $2",
                [
                    rows.fetch()?.into(),
                    rows.offset()?.into(),
                    CUT_OFF_MINUTES.into(),
                ],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(NotBooked {
                    booking_id: r.col("id")?,
                    appointment_id: r.col("appointment_id")?,
                    person_id: r.col("person_id")?,
                    appointment_start: r.col("start_datetime")?,
                    status: r.col::<String>("status")?.parse()?,
                })
            })
            .collect()
    }

    /// An appointment was cancelled or moved: cancel its ride.
    pub async fn on_cancelled(&self, appointment_id: Uuid) -> Result<()> {
        let to_cancel = self
            .db
            .in_txn::<_, Option<(Uuid, Uuid, Option<String>)>>(|txn| {
                Box::pin(async move {
                    let Some(row) = txn
                        .one(Stmt::new(
                            "SELECT id, person_id, status, provider_ref FROM transport_bookings \
                             WHERE appointment_id = $1 AND status NOT IN ('cancelled', 'failed') \
                             ORDER BY created_at DESC LIMIT 1 FOR UPDATE",
                            [appointment_id.into()],
                        ))
                        .await?
                    else {
                        return Ok(None);
                    };
                    let booking_id: Uuid = row.col("id")?;
                    let person_id: Uuid = row.col("person_id")?;
                    let status: BookingStatus = row.col::<String>("status")?.parse()?;
                    let provider_ref: Option<String> = row.col("provider_ref")?;
                    match status {
                        BookingStatus::NoProvider
                        | BookingStatus::Unconfirmed
                        | BookingStatus::Requested => {
                            // Either nothing was sent yet or provider booking is still in flight;
                            // mark cancelled atomically so any in-flight completion cancels with the provider.
                            txn.run(Stmt::new(
                                "UPDATE transport_bookings SET status = 'cancelled', last_error = NULL, \
                                 updated_at = now() WHERE id = $1",
                                [booking_id.into()],
                            ))
                            .await?;
                            AuditLogRepository::log(
                                txn,
                                "appointment",
                                appointment_id,
                                "transport_cancelled",
                                None,
                                Some(serde_json::json!({ "booking_id": booking_id })),
                                &UserContext::system(),
                            )
                            .await?;
                            Ok(None)
                        }
                        BookingStatus::Booked => Ok(Some((booking_id, person_id, provider_ref))),
                        BookingStatus::Cancelled | BookingStatus::Failed => Ok(None),
                    }
                })
            })
            .await?;
        if let Some((booking_id, person_id, provider_ref)) = to_cancel {
            self.cancel_provider_booking(
                booking_id,
                appointment_id,
                person_id,
                provider_ref.as_deref(),
                self.client.as_deref(),
                true,
            )
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod default_client_tests {
    use super::*;
    use crate::upstream::Person;
    use serde_json::json;

    fn person(addresses: serde_json::Value) -> Person {
        let mut data = serde_json::Map::new();
        data.insert("addresses".into(), addresses);
        Person {
            id: Uuid::new_v4(),
            data,
        }
    }

    #[tokio::test]
    async fn the_default_client_names_a_made_up_ride_in_a_window_before_the_appointment() {
        let start = crate::time::utc(2027, 3, 1, 10, 0, 0);
        let req = TransportRequest {
            reference: Uuid::new_v4(),
            pickup_address: "1 High St".into(),
            destination: "The clinic".into(),
            appointment_start: start,
            appointment_end: start + SignedDuration::from_mins(30),
        };
        let c = LoggingTransportClient;
        let got = c.book(&req).await.unwrap();
        assert_eq!(got.provider_ref, format!("stub-{}", req.reference));
        assert_eq!(got.window_start, start - SignedDuration::from_mins(90));
        assert_eq!(got.window_end, start - SignedDuration::from_mins(60));
        c.cancel(&got.provider_ref).await.unwrap();
    }

    #[test]
    fn only_demo_names_a_client_and_nothing_else_makes_rides_look_booked() {
        assert!(client_named(Some("demo")).is_some());
        assert!(client_named(Some(" Demo ")).is_some());
        for none in [
            None,
            Some(""),
            Some("none"),
            Some("NONE"),
            Some("log"),
            Some("acme"),
        ] {
            assert!(client_named(none).is_none(), "{none:?}");
        }
    }

    #[test]
    fn every_status_but_cancelled_and_failed_is_open() {
        use BookingStatus::*;
        for s in [Requested, Booked, NoProvider, Unconfirmed] {
            assert!(s.is_open(), "{s:?}");
        }
        assert!(!Cancelled.is_open() && !Failed.is_open());
    }

    #[test]
    fn a_pickup_address_is_text_or_its_parts_in_order_or_nothing() {
        let text = person(json!([{ "text": "  Flat 2, 1 High St  ", "city": "ignored" }]));
        assert_eq!(pickup_address(&text).as_deref(), Some("Flat 2, 1 High St"));
        let parts = person(
            json!([{ "line": ["1 High St", "Flat 2"], "city": "Leeds", "postalCode": "LS1 1AA" }]),
        );
        assert_eq!(
            pickup_address(&parts).as_deref(),
            Some("1 High St, Flat 2, Leeds, LS1 1AA")
        );
        let one_line =
            person(json!([{ "line": "1 High St", "postal_code": "LS1 1AA", "district": "North" }]));
        assert_eq!(
            pickup_address(&one_line).as_deref(),
            Some("1 High St, North, LS1 1AA")
        );
        for none in [
            person(json!([])),
            person(json!([{}])),
            person(json!([{ "text": "   ", "line": ["  "] }])),
            person(json!([{ "city": "Leeds", "postal_code": "LS1 1AA" }])),
            person(json!([{ "line1": "1 High St", "city": "Leeds", "use": "old" }])),
            person(json!("not a list")),
        ] {
            assert_eq!(pickup_address(&none), None);
        }
        let no_addresses = Person {
            id: Uuid::new_v4(),
            data: serde_json::Map::new(),
        };
        assert_eq!(pickup_address(&no_addresses), None);
    }
}
