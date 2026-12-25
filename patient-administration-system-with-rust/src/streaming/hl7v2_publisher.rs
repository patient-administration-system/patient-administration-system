//! HL7 v2 MLLP outbound publisher.
//!
//! Subscribes to the transactional outbox via [`EventPublisher`]; when the
//! dispatcher hands an event in, this publisher:
//!
//! 1. Loads the underlying domain row (Encounter / Appointment / Bed) from
//!    the local PAS database.
//! 2. Hydrates the patient (and optionally the practitioner) from
//!    `person-service` / `worker-service` via [`PersonClient`] / [`WorkerClient`].
//! 3. Builds the appropriate HL7 v2 wire frame using the encoders in
//!    [`crate::hl7v2::encode`].
//! 4. Opens a fresh MLLP TCP connection to `peer`, sends the frame, awaits
//!    the ACK with a bounded timeout, parses MSA-1, and returns:
//!    - `AA` → `Ok(())`.
//!    - `AE` / `AR` / no ACK / connect failure → `Err(Error::Streaming)`,
//!      which causes the outbox dispatcher to bump `retry_count` and
//!      eventually DLQ the row.
//!
//! **Scope.** The publisher handles every event the PAS API emits today
//! that has a standard ADT or SIU trigger. Event types that don't have a
//! 1:1 wire mapping (e.g. `LetterGenerated`, `BedStatusChanged`,
//! `RTTClockStarted`, billing / coverage / waitlist events) are logged
//! at debug and acknowledged with `Ok(())` — the outbox row + webhook
//! sink remain the durable record. Adding a new mapping is a one-line
//! addition to `dispatch_to_trigger` plus an encoder.

use crate::db::sql::Pool;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::net::TcpStream;
use tokio::time::timeout;
use uuid::Uuid;

use crate::db::repositories::appointment::AppointmentRepository;
use crate::db::repositories::bed::{BedLocation, BedRepository};
use crate::db::repositories::encounter::EncounterRepository;
use crate::hl7v2::encode::{EncodeContext, ReferralRef, encode_adt, encode_siu_for_referral};
use crate::hl7v2::mllp;
use crate::hl7v2::{SegmentRead, parse_message};
use crate::models::appointment::{Appointment, AppointmentStatus};
use crate::models::encounter::Encounter;
use crate::streaming::{DomainEvent, EventPublisher};
use crate::upstream::{PersonClient, UserContext, WorkerClient};
use crate::{Error, Result};

const ACK_TIMEOUT_SECS: u64 = 5;
const CONNECT_TIMEOUT_SECS: u64 = 3;

/// Outbound MLLP publisher. Build with [`Hl7v2MllpPublisher::new`] and
/// fluent-attach upstream clients via [`Hl7v2MllpPublisher::with_person_client`]
/// / [`Hl7v2MllpPublisher::with_worker_client`].
pub struct Hl7v2MllpPublisher {
    db: Pool,
    peer: String,
    sender: String,
    receiver: String,
    person_client: Option<Arc<dyn PersonClient>>,
    worker_client: Option<Arc<dyn WorkerClient>>,
}

impl Hl7v2MllpPublisher {
    /// Build a publisher with no upstream clients. Without at least a
    /// `PersonClient` the publisher will fail every encounter/appointment
    /// event with `Error::Streaming("person_client unset")` — main wires
    /// it from the same `PERSON_SERVICE_URL` it uses for the REST proxies.
    pub fn new(db: Pool, peer: String, sender: &str, receiver: &str) -> Self {
        Self {
            db,
            peer,
            sender: sender.to_string(),
            receiver: receiver.to_string(),
            person_client: None,
            worker_client: None,
        }
    }

    pub fn with_person_client(mut self, c: Arc<dyn PersonClient>) -> Self {
        self.person_client = Some(c);
        self
    }

    pub fn with_worker_client(mut self, c: Arc<dyn WorkerClient>) -> Self {
        self.worker_client = Some(c);
        self
    }

    async fn send_frame(&self, payload: &[u8]) -> Result<String> {
        let connect = TcpStream::connect(&self.peer);
        let stream = timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS), connect)
            .await
            .map_err(|_| Error::Streaming(format!("MLLP connect to {} timed out", self.peer)))?
            .map_err(|e| Error::Streaming(format!("MLLP connect to {}: {e}", self.peer)))?;
        let (mut r, mut w) = stream.into_split();
        mllp::write_frame(&mut w, payload).await?;
        let ack = timeout(
            Duration::from_secs(ACK_TIMEOUT_SECS),
            mllp::read_frame(&mut r),
        )
        .await
        .map_err(|_| Error::Streaming("MLLP ACK timeout".to_string()))??
        .ok_or_else(|| Error::Streaming("MLLP peer closed before ACK".to_string()))?;
        let ack_str = String::from_utf8(ack)
            .map_err(|e| Error::Streaming(format!("MLLP ACK is not UTF-8: {e}")))?;
        Ok(ack_str)
    }

    fn check_ack(ack: &str) -> Result<()> {
        let msg =
            parse_message(ack).map_err(|e| Error::Streaming(format!("ACK parse failed: {e}")))?;
        let msa = msg
            .segment("MSA")
            .ok_or_else(|| Error::Streaming("ACK missing MSA segment".to_string()))?;
        let code = msa.raw(1);
        // NFR-32: AR means the receiver will never take this message, so it is dead-lettered at once; AE, an
        // unknown code or an unreadable ACK may pass on a retry. The receiver's MSA-3 is not kept: it may quote
        // a value from the message (NFR-33).
        match code.as_str() {
            "AA" => Ok(()),
            "AR" => Err(Error::DeliveryRejected("peer answered AR".into())),
            "AE" => Err(Error::DeliveryDeferred {
                message: "peer answered AE".into(),
                retry_after_secs: None,
            }),
            other => Err(Error::Streaming(format!("unknown ACK code {other:?}"))),
        }
    }

    async fn dispatch(&self, event: &DomainEvent) -> Result<Option<String>> {
        let ctx = UserContext {
            user_id: Some("pas-publisher".into()),
            user_ip: None,
            user_agent: Some("pas-mllp-publisher/0.44".into()),
        };
        let control_id = event.id.to_string();
        let now = jiff::Timestamp::now();

        match wire_trigger(&event.event_type) {
            Some(Wire::Adt(trigger)) => self.adt(event, trigger, &control_id, now, &ctx).await,
            Some(Wire::Siu(trigger)) => self.siu(event, trigger, &control_id, now, &ctx).await,
            None => {
                let other = &event.event_type;
                tracing::debug!(
                    event_type = %other,
                    event_id = %event.id,
                    "no HL7 v2 wire mapping; outbox row + webhook sink remain authoritative"
                );
                Ok(None)
            }
        }
    }

    async fn adt(
        &self,
        event: &DomainEvent,
        trigger: &str,
        control_id: &str,
        now: jiff::Timestamp,
        ctx: &UserContext,
    ) -> Result<Option<String>> {
        let pc = self
            .person_client
            .as_deref()
            .ok_or_else(|| Error::Streaming("person_client unset".into()))?;
        let encounter_id = extract_uuid(&event.payload, "encounter_id").ok_or_else(|| {
            Error::Streaming(format!("{} payload missing encounter_id", event.event_type))
        })?;
        let enc = self.visit(event, trigger, encounter_id).await?;
        let at = self.location(event, "bed_id").await?;
        // Where a transferred patient came from (PV1-6).
        let before = match trigger {
            "A02" => self.location(event, "from_bed_id").await?,
            _ => None,
        };
        let person = pc.get(enc.person_id, ctx).await?;
        let enc_ctx = EncodeContext {
            sender: &self.sender,
            receiver: &self.receiver,
            trigger,
            control_id,
            now,
        };
        Ok(Some(encode_adt(
            enc_ctx,
            &person,
            &enc,
            at.as_ref(),
            before.as_ref(),
        )))
    }

    /// The encounter as it was when the event was queued: it may have changed since (FND-134). An event queued before
    /// that was kept has the encounter as it is now, without an end that is not its own.
    async fn visit(&self, event: &DomainEvent, trigger: &str, id: Uuid) -> Result<Encounter> {
        if let Some(then) = EncounterRepository::as_of_event(&self.db, id, event.id).await? {
            return Ok(then);
        }
        let mut now = EncounterRepository::find_by_id(&self.db, id)
            .await?
            .ok_or_else(|| Error::Streaming(format!("encounter {id} not found")))?;
        if trigger != "A03" {
            now.period_end = None;
        }
        Ok(now)
    }

    /// The location of the bed the event names under `key`, if it names one.
    async fn location(&self, event: &DomainEvent, key: &str) -> Result<Option<BedLocation>> {
        match extract_uuid(&event.payload, key) {
            Some(id) => BedRepository::location_of(&self.db, id).await,
            None => Ok(None),
        }
    }

    /// The appointment as it was when `event` was queued: a message that waited, or is sent again, tells what
    /// happened then (FND-142). An event queued before that was kept has the appointment as it is now, with a status
    /// that fits the trigger.
    async fn appointment(
        &self,
        event: &DomainEvent,
        trigger: &str,
        id: Uuid,
    ) -> Result<Appointment> {
        if let Some(then) = AppointmentRepository::as_of_event(&self.db, id, event.id).await? {
            return Ok(then);
        }
        let mut now = AppointmentRepository::find_by_id(&self.db, id)
            .await?
            .ok_or_else(|| Error::Streaming(format!("appointment {id} not found")))?;
        now.status = match (trigger, now.status) {
            ("S15", _) => AppointmentStatus::Cancelled,
            ("S26", _) => AppointmentStatus::NoShow,
            (_, AppointmentStatus::Cancelled | AppointmentStatus::NoShow) => {
                AppointmentStatus::Booked
            }
            (_, status) => status,
        };
        Ok(now)
    }

    async fn siu(
        &self,
        event: &DomainEvent,
        trigger: &str,
        control_id: &str,
        now: jiff::Timestamp,
        ctx: &UserContext,
    ) -> Result<Option<String>> {
        let pc = self
            .person_client
            .as_deref()
            .ok_or_else(|| Error::Streaming("person_client unset".into()))?;
        let appointment_id = extract_uuid(&event.payload, "appointment_id").ok_or_else(|| {
            Error::Streaming(format!(
                "{} payload missing appointment_id",
                event.event_type
            ))
        })?;
        let appt = self.appointment(event, trigger, appointment_id).await?;
        let person = pc.get(appt.person_id, ctx).await?;
        let enc_ctx = EncodeContext {
            sender: &self.sender,
            receiver: &self.receiver,
            trigger,
            control_id,
            now,
        };
        let referral = crate::referrals::referral_of_appointment(&self.db, appt.id)
            .await?
            .map(|(id, external_ref)| ReferralRef { id, external_ref });
        Ok(Some(encode_siu_for_referral(
            enc_ctx,
            &person,
            &appt,
            None,
            referral.as_ref(),
        )))
    }
}

#[async_trait]
impl EventPublisher for Hl7v2MllpPublisher {
    async fn publish(&self, event: DomainEvent) -> Result<()> {
        let frame = match self.dispatch(&event).await? {
            Some(f) => f,
            None => return Ok(()),
        };
        let ack = self.send_frame(frame.as_bytes()).await?;
        Self::check_ack(&ack)
    }

    /// Only the event types with an HL7 v2 message reach the peer.
    fn recipients(&self, event_type: &str) -> Vec<String> {
        match wire_trigger(event_type) {
            Some(_) => vec![format!("hl7v2 {}", self.peer)],
            None => Vec::new(),
        }
    }
}

/// The HL7 v2 message an event becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    /// An ADT message with this trigger.
    Adt(&'static str),
    /// A SIU message with this trigger.
    Siu(&'static str),
}

/// The HL7 v2 message an event of this type is sent as, or `None` for one that is not sent over MLLP.
pub fn wire_trigger(event_type: &str) -> Option<Wire> {
    Some(match event_type {
        "EncounterRegistered" => Wire::Adt("A04"),
        "EncounterAdmitted" => Wire::Adt("A01"),
        "EncounterPreAdmitted" => Wire::Adt("A05"),
        "EncounterPreAdmitCancelled" => Wire::Adt("A38"),
        "EncounterPromotedToInpatient" => Wire::Adt("A06"),
        "EncounterDemotedToOutpatient" => Wire::Adt("A07"),
        "EncounterCancelled" => Wire::Adt("A11"),
        "EncounterTransferred" => Wire::Adt("A02"),
        "EncounterTransferCancelled" => Wire::Adt("A12"),
        "EncounterDischarged" => Wire::Adt("A03"),
        "EncounterDischargeCancelled" => Wire::Adt("A13"),
        "AppointmentBooked" => Wire::Siu("S12"),
        "AppointmentRescheduled" => Wire::Siu("S13"),
        "AppointmentModified" => Wire::Siu("S14"),
        "AppointmentCancelled" => Wire::Siu("S15"),
        "AppointmentNoShow" => Wire::Siu("S26"),
        _ => return None,
    })
}

fn extract_uuid(v: &serde_json::Value, key: &str) -> Option<Uuid> {
    v.get(key)
        .and_then(|x| x.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn publisher(peer: String) -> Hl7v2MllpPublisher {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        Hl7v2MllpPublisher::new(pool, peer, "PAS", "EMR")
    }

    /// An event with no message of its own is done at once: nothing is sent, and nobody is named as told.
    #[tokio::test]
    async fn an_event_without_a_message_is_finished_and_names_no_receiver() {
        let p = publisher("192.0.2.1:9".into());
        let event = DomainEvent::new("SlotReleased", json!({}));
        p.publish(event).await.expect("nothing to send");
        assert!(p.recipients("SlotReleased").is_empty());
        assert_eq!(p.recipients("AppointmentBooked"), ["hl7v2 192.0.2.1:9"]);
    }

    #[test]
    fn only_an_event_with_a_wire_message_reaches_the_peer() {
        assert_eq!(wire_trigger("AppointmentBooked"), Some(Wire::Siu("S12")));
        assert_eq!(wire_trigger("EncounterAdmitted"), Some(Wire::Adt("A01")));
        assert_eq!(wire_trigger("SlotReleased"), None);
        assert_eq!(wire_trigger("LetterGenerated"), None);
    }

    #[test]
    fn test_check_ack_accepts_aa() {
        let ack = "MSH|^~\\&|PAS|FAC|EMR|FAC|20260531120000||ACK|MSG1|P|2.5\rMSA|AA|MSG1\r";
        Hl7v2MllpPublisher::cls_check_ack(ack).expect("AA must pass");
    }

    #[test]
    fn test_check_ack_rejects_ae_with_diagnostics() {
        let ack =
            "MSH|^~\\&|PAS|FAC|EMR|FAC|20260531120000||ACK|MSG2|P|2.5\rMSA|AE|MSG2|PID-5 missing\r";
        let err = Hl7v2MllpPublisher::cls_check_ack(ack).expect_err("AE must fail");
        match err {
            Error::DeliveryDeferred { message, .. } => {
                assert!(message.contains("AE"));
                assert!(!message.contains("PID-5"), "the peer's text is not kept");
            }
            other => panic!("expected DeliveryDeferred, got {other:?}"),
        }
    }

    #[test]
    fn test_check_ack_rejects_ar() {
        let ack =
            "MSH|^~\\&|PAS|FAC|EMR|FAC|20260531120000||ACK|MSG3|P|2.5\rMSA|AR|MSG3|bad header\r";
        let err = Hl7v2MllpPublisher::cls_check_ack(ack).expect_err("AR must fail");
        assert!(matches!(err, Error::DeliveryRejected(ref s) if s.contains("AR")));
    }

    #[test]
    fn test_check_ack_missing_msa() {
        let ack = "MSH|^~\\&|PAS|FAC|EMR|FAC|20260531120000||ACK|MSG4|P|2.5\r";
        let err = Hl7v2MllpPublisher::cls_check_ack(ack).expect_err("missing MSA must fail");
        assert!(matches!(err, Error::Streaming(ref s) if s.contains("MSA")));
    }

    #[test]
    fn test_extract_uuid_handles_missing_and_bad_input() {
        let id = Uuid::new_v4();
        let good = json!({ "encounter_id": id.to_string(), "bed_id": "not-a-uuid" });
        assert_eq!(extract_uuid(&good, "encounter_id"), Some(id));
        assert_eq!(extract_uuid(&good, "bed_id"), None);
        assert_eq!(extract_uuid(&good, "absent"), None);
    }

    impl Hl7v2MllpPublisher {
        fn cls_check_ack(ack: &str) -> Result<()> {
            Self::check_ack(ack)
        }
    }

    #[tokio::test]
    async fn dispatch_handles_unmapped_event_and_missing_clients_or_ids() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;

        let pub_no_client =
            Hl7v2MllpPublisher::new(pool.clone(), "127.0.0.1:1".to_string(), "PAS", "EMR");
        let unmapped = DomainEvent::new("ChargeRecorded", json!({ "id": Uuid::new_v4() }));
        let sub = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_test_writer()
            .finish();
        let _guard = tracing::subscriber::set_default(sub);
        assert_eq!(
            pub_no_client.dispatch(&unmapped).await.expect("unmapped"),
            None
        );
        // publish() on unmapped event succeeds without opening a socket.
        pub_no_client.publish(unmapped).await.expect("publish noop");

        let adt_ev = DomainEvent::new("EncounterAdmitted", json!({}));
        assert!(pub_no_client.dispatch(&adt_ev).await.is_err());

        let siu_ev = DomainEvent::new("AppointmentBooked", json!({}));
        assert!(pub_no_client.dispatch(&siu_ev).await.is_err());

        let pc: Arc<dyn PersonClient> = Arc::new(crate::upstream::StubPersonClient::new());
        let pub_with_client = pub_no_client.with_person_client(pc);
        assert!(pub_with_client.dispatch(&adt_ev).await.is_err());
        assert!(pub_with_client.dispatch(&siu_ev).await.is_err());

        let bad_code = "MSH|^~\\&|PAS|FAC|EMR|FAC|20260531120000||ACK|MSG5|P|2.5\rMSA|ZZ|MSG5\r";
        assert!(Hl7v2MllpPublisher::cls_check_ack(bad_code).is_err());
    }
}
