//! streaming
//!
//! Domain event publishing for the Patient Administration System.
//!
//! [`DomainEvent`] is a typed envelope for outbox events. [`EventPublisher`]
//! is the async trait that backends implement. v0.1 ships two implementations:
//!
//! - [`InMemoryEventPublisher`] — stores events in a `Mutex<Vec<…>>` so tests
//!   and the in-process dispatcher can replay them.
//! - [`FluvioEventPublisher`] — stub that always returns `Error::Streaming`.
//!   Real Fluvio wiring is deferred.
//!
//! The [`dispatcher`] module polls the transactional outbox and forwards
//! events to the configured [`EventPublisher`].

pub mod dispatcher;
pub mod hl7v2_publisher;
pub mod webhook;

pub use hl7v2_publisher::Hl7v2MllpPublisher;
pub use webhook::WebhookEventPublisher;
// `CompositePublisher` is defined in this module — no re-export needed,
// but list it here in the module-level rustdoc so callers don't miss it.
//
// Use [`CompositePublisher`] when more than one backend is configured.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

use crate::Result;

/// A serialized domain event ready for publication.
///
/// `event_type` is a free-form string matching the names listed in `spec.md`
/// §6.3 (e.g. `"PatientCreated"`, `"EncounterAdmitted"`,
/// `"EncounterDischargeCancelled"`). `payload` is an already-encoded JSON
/// value so producers don't need to share types with consumers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainEvent {
    /// Unique event identifier (matches the outbox row id when applicable).
    pub id: Uuid,
    /// Event type tag, e.g. `"PatientCreated"`.
    pub event_type: String,
    /// JSON-encoded event body.
    pub payload: Value,
    /// Wall-clock time at which the event was constructed.
    pub at: jiff::Timestamp,
}

impl DomainEvent {
    /// Construct a new event with a fresh UUID and the current timestamp.
    pub fn new(event_type: impl Into<String>, payload: Value) -> Self {
        Self {
            id: Uuid::new_v4(),
            event_type: event_type.into(),
            payload,
            at: jiff::Timestamp::now(),
        }
    }
}

/// Asynchronous publisher of [`DomainEvent`]s.
///
/// Implementations should be cheap to clone (or shared behind `Arc`) so they
/// can live inside `AppState`.
#[async_trait]
pub trait EventPublisher: Send + Sync {
    /// Publish a single event. Backends are expected to either persist the
    /// event durably or hand it to a transport such as Fluvio.
    async fn publish(&self, event: DomainEvent) -> Result<()>;

    /// Who an event of this type reaches when [`Self::publish`] succeeds, for the disclosure log (OEMR-3): a
    /// short name and the receiver's address, never a credential. A publisher that sends nowhere answers
    /// nothing, which is the default.
    fn recipients(&self, _event_type: &str) -> Vec<String> {
        Vec::new()
    }

    /// Who has this event although [`Self::publish`] failed: with more than one receiver, one may take what another
    /// refuses. For the disclosure log, when the event is given up.
    fn reached(&self, _event: uuid::Uuid, _event_type: &str) -> Vec<String> {
        Vec::new()
    }
}

/// A publisher that keeps nothing (audit PA-05, PA-11). Two uses:
///
/// - **The services' after-commit events.** Every service writes its event to the outbox in the same
///   transaction as the change, and the outbox dispatcher alone delivers outbox rows to the network. The
///   services also announce each change once more after the commit, for in-process listeners; there are none,
///   and giving them the network publisher sent every event twice with two ids, so they get this one.
/// - **The dispatcher when no sink is configured.** Events are marked published and go nowhere, in constant
///   memory (the in-memory publisher kept every event for the life of the process). The server warns at start.
pub struct DiscardingPublisher;

#[async_trait]
impl EventPublisher for DiscardingPublisher {
    async fn publish(&self, event: DomainEvent) -> Result<()> {
        tracing::trace!(target: "pas::events", event_type = %event.event_type, "event kept in process only");
        Ok(())
    }
}

/// In-memory publisher for tests: it keeps every event so a test can read them back.
///
/// Events are appended to an internal `Vec` guarded by a `tokio::sync::Mutex`
/// and can be inspected via [`InMemoryEventPublisher::events`].
pub struct InMemoryEventPublisher {
    events: tokio::sync::Mutex<Vec<DomainEvent>>,
}

impl InMemoryEventPublisher {
    /// Construct an empty in-memory publisher.
    pub fn new() -> Self {
        Self {
            events: tokio::sync::Mutex::new(Vec::new()),
        }
    }

    /// Return a snapshot of every event published so far.
    pub async fn events(&self) -> Vec<DomainEvent> {
        self.events.lock().await.clone()
    }
}

impl Default for InMemoryEventPublisher {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl EventPublisher for InMemoryEventPublisher {
    async fn publish(&self, event: DomainEvent) -> Result<()> {
        self.events.lock().await.push(event);
        Ok(())
    }

    fn recipients(&self, _event_type: &str) -> Vec<String> {
        vec!["in-memory test publisher".to_string()]
    }
}

/// Fan-out publisher (v0.14). Wraps a non-empty list of downstream
/// publishers and forwards every event to **all** of them in order.
///
/// Failure semantics are deliberately conservative: if **any** downstream
/// publisher returns an error, the composite returns that error. The
/// outbox dispatcher will then leave the row unpublished and retry it on
/// the next tick — which means receivers that already accepted the event
/// will see it again. Receivers must therefore be **idempotent on
/// `event.id`**, which is documented for the webhook publisher's
/// `X-PAS-Event-Id` header and is also the recommended pattern for the
/// HL7 v2 MLLP peer (use MSH-10 control id as the dedup key).
///
/// A first-failure-wins / all-or-nothing model is the right default for
/// healthcare interop: it's easier to handle a duplicate event than to
/// silently lose one because a single sink went down.
pub struct CompositePublisher {
    children: Vec<Arc<dyn EventPublisher>>,
    /// Which children already took which event, so a retry after a later child failed does not send it to
    /// them again. In memory and bounded (the oldest entries go first): it covers the retries of one process,
    /// which is where the outbox's backoff retries happen; after a restart delivery is at least once, as the
    /// receivers are told (they de-duplicate on `event.id`).
    delivered: std::sync::Mutex<Delivered>,
}

/// The bounded record of (event, child) deliveries.
#[derive(Default)]
struct Delivered {
    set: std::collections::HashSet<(uuid::Uuid, usize)>,
    order: std::collections::VecDeque<(uuid::Uuid, usize)>,
}

/// How many (event, child) deliveries [`CompositePublisher`] remembers.
const DELIVERED_CAP: usize = 50_000;

impl Delivered {
    fn has(&self, key: (uuid::Uuid, usize)) -> bool {
        self.set.contains(&key)
    }
    fn add(&mut self, key: (uuid::Uuid, usize)) {
        if self.set.insert(key) {
            self.order.push_back(key);
            while self.order.len() > DELIVERED_CAP {
                if let Some(old) = self.order.pop_front() {
                    self.set.remove(&old);
                }
            }
        }
    }
    fn forget(&mut self, id: uuid::Uuid, children: usize) {
        for i in 0..children {
            self.set.remove(&(id, i));
        }
        self.order.retain(|(e, _)| *e != id);
    }
}

impl CompositePublisher {
    /// Build a new fan-out publisher. `children` must be non-empty;
    /// callers in `main.rs` are expected to branch on the empty case
    /// and select `InMemoryEventPublisher` directly instead.
    pub fn new(children: Vec<Arc<dyn EventPublisher>>) -> Self {
        debug_assert!(
            !children.is_empty(),
            "CompositePublisher must wrap at least one child"
        );
        Self {
            children,
            delivered: std::sync::Mutex::default(),
        }
    }

    /// Returns the number of downstream publishers. Exposed for logs
    /// and tests.
    pub fn len(&self) -> usize {
        self.children.len()
    }

    /// `true` iff this composite has no downstream publishers — never
    /// `true` in practice because `new` asserts non-empty input. Kept
    /// for completeness and clippy.
    pub fn is_empty(&self) -> bool {
        self.children.is_empty()
    }
}

#[async_trait]
impl EventPublisher for CompositePublisher {
    async fn publish(&self, event: DomainEvent) -> Result<()> {
        let id = event.id;
        let done = |i: usize| {
            self.delivered
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .has((id, i))
        };
        // Each child is tried, whatever another says (FND-220).
        let (mut refused, mut later) = (None, None);
        for (i, child) in self.children.iter().enumerate() {
            if done(i) {
                continue;
            }
            match child.publish(event.clone()).await {
                Ok(()) => self
                    .delivered
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .add((id, i)),
                Err(e @ crate::Error::DeliveryRejected(_)) => refused = refused.or(Some(e)),
                Err(e) => later = later.or(Some(e)),
            }
        }
        // While one may still take it, it is tried again; only then is a refusal the answer.
        if let Some(e) = later.or(refused) {
            return Err(e);
        }
        // Every child has it: nothing more to remember for this event.
        self.delivered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .forget(id, self.children.len());
        Ok(())
    }

    fn reached(&self, event: uuid::Uuid, event_type: &str) -> Vec<String> {
        let delivered = self
            .delivered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let children = self.children.iter().enumerate();
        children
            .filter(|(i, _)| delivered.has((event, *i)))
            .flat_map(|(_, child)| child.recipients(event_type))
            .collect()
    }

    fn recipients(&self, event_type: &str) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for child in &self.children {
            for r in child.recipients(event_type) {
                if !all.contains(&r) {
                    all.push(r);
                }
            }
        }
        all
    }
}

/// Stub Fluvio publisher.
///
/// Always returns `Error::Streaming` — production Fluvio integration is
/// deferred. The type exists so callers can wire the right trait object in
/// configurations that *intend* to use Fluvio.
pub struct FluvioEventPublisher;

impl FluvioEventPublisher {
    /// Construct the stub publisher.
    pub fn new() -> Self {
        Self
    }
}

impl Default for FluvioEventPublisher {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl EventPublisher for FluvioEventPublisher {
    async fn publish(&self, _event: DomainEvent) -> Result<()> {
        Err(crate::Error::Streaming(
            "FluvioEventPublisher not implemented in v0.1".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The disclosure log names whom an event went to (OEMR-3): nobody twice, and nobody when it went nowhere.
    #[test]
    fn a_fan_out_names_each_receiver_once_and_a_discarded_event_has_none() {
        let memory = || Arc::new(InMemoryEventPublisher::default()) as Arc<dyn EventPublisher>;
        let both = CompositePublisher::new(vec![memory(), Arc::new(DiscardingPublisher), memory()]);
        assert_eq!(
            both.recipients("PatientCreated"),
            ["in-memory test publisher"]
        );
        assert!(DiscardingPublisher.recipients("PatientCreated").is_empty());
    }

    /// With two receivers, one may take what the other refuses, and the disclosure log must name the one that has it
    /// (FND-220).
    #[tokio::test]
    async fn a_fan_out_that_failed_names_the_receivers_that_took_the_event() {
        let taken = Arc::new(InMemoryEventPublisher::default());
        let both = CompositePublisher::new(vec![Arc::new(FluvioEventPublisher), taken.clone()]);
        let event = DomainEvent::new("PatientCreated", json!({}));
        assert!(both.reached(event.id, "PatientCreated").is_empty());
        both.publish(event.clone()).await.unwrap_err();
        assert_eq!(taken.events().await.len(), 1);
        assert_eq!(
            both.reached(event.id, "PatientCreated"),
            ["in-memory test publisher"]
        );
        assert!(
            both.reached(uuid::Uuid::new_v4(), "PatientCreated")
                .is_empty()
        );
    }

    /// The record of deliveries has a limit: the oldest is forgotten, and may then be sent again.
    #[test]
    fn the_record_of_deliveries_forgets_the_oldest() {
        let mut d = Delivered::default();
        let first = (uuid::Uuid::new_v4(), 0);
        d.add(first);
        d.add(first);
        for _ in 0..DELIVERED_CAP {
            assert!(d.has(first));
            d.add((uuid::Uuid::new_v4(), 0));
        }
        assert!(!d.has(first));
        assert_eq!((d.set.len(), d.order.len()), (DELIVERED_CAP, DELIVERED_CAP));
    }

    #[tokio::test]
    async fn test_in_memory_publish_records_event() {
        let publisher = InMemoryEventPublisher::new();
        let event = DomainEvent::new("PatientCreated", json!({ "id": "abc" }));
        publisher
            .publish(event.clone())
            .await
            .expect("publish should succeed");
        let events = publisher.events().await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, event.id);
        assert_eq!(events[0].event_type, "PatientCreated");
        assert_eq!(events[0].payload, json!({ "id": "abc" }));
    }

    #[tokio::test]
    async fn test_in_memory_publisher_preserves_order() {
        let publisher = InMemoryEventPublisher::new();
        for i in 0..3 {
            publisher
                .publish(DomainEvent::new("EncounterCreated", json!({ "seq": i })))
                .await
                .unwrap();
        }
        let events = publisher.events().await;
        assert_eq!(events.len(), 3);
        for (i, e) in events.iter().enumerate() {
            assert_eq!(e.payload["seq"], i as i64);
        }
    }

    #[tokio::test]
    async fn test_fluvio_publish_returns_err() {
        let publisher = FluvioEventPublisher::new();
        let event = DomainEvent::new("PatientCreated", json!({}));
        let err = publisher
            .publish(event)
            .await
            .expect_err("Fluvio stub must fail");
        match err {
            crate::Error::Streaming(msg) => {
                assert!(msg.contains("not implemented"), "msg: {msg}");
            }
            other => panic!("expected Streaming, got {other:?}"),
        }
    }

    struct FailingPublisher;
    #[async_trait]
    impl EventPublisher for FailingPublisher {
        async fn publish(&self, _event: DomainEvent) -> Result<()> {
            Err(crate::Error::Streaming("boom".into()))
        }
    }

    #[tokio::test]
    async fn test_composite_fans_out_to_all_children() {
        let a = Arc::new(InMemoryEventPublisher::new());
        let b = Arc::new(InMemoryEventPublisher::new());
        let composite = CompositePublisher::new(vec![a.clone(), b.clone()]);
        assert_eq!(composite.len(), 2);
        composite
            .publish(DomainEvent::new("PatientCreated", json!({ "x": 1 })))
            .await
            .expect("ok");
        let a_events = a.events().await;
        let b_events = b.events().await;
        assert_eq!(a_events.len(), 1);
        assert_eq!(b_events.len(), 1);
        assert_eq!(a_events[0].id, b_events[0].id);
    }

    /// FND-220: the first refused every event, and the second got none of them.
    #[tokio::test]
    async fn the_other_children_get_what_one_refuses() {
        struct Refusing(crate::Error);
        #[async_trait]
        impl EventPublisher for Refusing {
            async fn publish(&self, _event: DomainEvent) -> Result<()> {
                Err(match &self.0 {
                    crate::Error::DeliveryRejected(m) => crate::Error::DeliveryRejected(m.clone()),
                    _ => crate::Error::Streaming("later".into()),
                })
            }
        }
        let healthy = Arc::new(InMemoryEventPublisher::new());
        let no = || crate::Error::DeliveryRejected("404".into());
        let later = || crate::Error::Streaming("later".into());
        let composite = CompositePublisher::new(vec![Arc::new(Refusing(no())), healthy.clone()]);
        for _ in 0..5 {
            let event = DomainEvent::new("AppointmentBooked", json!({}));
            let answer = composite.publish(event).await;
            assert!(
                matches!(answer, Err(crate::Error::DeliveryRejected(_))),
                "{answer:?}"
            );
        }
        assert_eq!(healthy.events().await.len(), 5);
        // One refuses for good and another only for now: it is tried again, not given up.
        for children in [[no(), later()], [later(), no()]] {
            let children = children.map(|e| Arc::new(Refusing(e)) as Arc<dyn EventPublisher>);
            let composite = CompositePublisher::new(children.to_vec());
            let answer = composite
                .publish(DomainEvent::new("AppointmentBooked", json!({})))
                .await;
            assert!(
                matches!(answer, Err(crate::Error::Streaming(_))),
                "{answer:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_composite_propagates_first_child_failure() {
        let healthy = Arc::new(InMemoryEventPublisher::new());
        let failing = Arc::new(FailingPublisher);
        // Failing child runs first → composite must surface its error.
        let composite = CompositePublisher::new(vec![
            failing.clone(),
            healthy.clone() as Arc<dyn EventPublisher>,
        ]);
        let err = composite
            .publish(DomainEvent::new("PatientCreated", json!({})))
            .await
            .expect_err("must fail");
        match err {
            crate::Error::Streaming(msg) => assert!(msg.contains("boom"), "msg: {msg}"),
            other => panic!("expected Streaming, got {other:?}"),
        }
        assert_eq!(
            healthy.events().await.len(),
            1,
            "the other has it all the same"
        );
    }

    /// Fails until told to pass, counting its calls.
    struct FlakyPublisher {
        calls: std::sync::atomic::AtomicUsize,
        pass: std::sync::atomic::AtomicBool,
    }
    #[async_trait]
    impl EventPublisher for FlakyPublisher {
        async fn publish(&self, _event: DomainEvent) -> Result<()> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.pass.load(std::sync::atomic::Ordering::SeqCst) {
                Ok(())
            } else {
                Err(crate::Error::Streaming("not yet".into()))
            }
        }
    }

    #[tokio::test]
    async fn test_a_retry_does_not_send_again_to_a_child_that_took_it() {
        let first = Arc::new(InMemoryEventPublisher::new());
        let flaky = Arc::new(FlakyPublisher {
            calls: Default::default(),
            pass: Default::default(),
        });
        let composite = CompositePublisher::new(vec![
            first.clone(),
            flaky.clone() as Arc<dyn EventPublisher>,
        ]);
        let ev = DomainEvent::new("AppointmentBooked", json!({}));
        assert!(composite.publish(ev.clone()).await.is_err());
        assert!(composite.publish(ev.clone()).await.is_err());
        flaky.pass.store(true, std::sync::atomic::Ordering::SeqCst);
        composite.publish(ev.clone()).await.unwrap();
        assert_eq!(
            first.events().await.len(),
            1,
            "the first child got it once, not three times"
        );
        assert_eq!(flaky.calls.load(std::sync::atomic::Ordering::SeqCst), 3);
        // Once every child has it, it is forgotten: a new publish of the same id (a replay) goes to all.
        assert!(composite.delivered.lock().unwrap().set.is_empty());
        composite.publish(ev).await.unwrap();
        assert_eq!(first.events().await.len(), 2);
    }

    #[test]
    fn test_the_record_of_deliveries_is_bounded() {
        let mut d = Delivered::default();
        for _ in 0..(DELIVERED_CAP + 10) {
            d.add((uuid::Uuid::new_v4(), 0));
        }
        assert_eq!(d.set.len(), DELIVERED_CAP);
        assert_eq!(d.order.len(), DELIVERED_CAP);
    }

    #[tokio::test]
    async fn test_composite_with_single_child_is_equivalent() {
        let child = Arc::new(InMemoryEventPublisher::new());
        let composite = CompositePublisher::new(vec![child.clone()]);
        composite
            .publish(DomainEvent::new("PatientCreated", json!({ "x": 7 })))
            .await
            .expect("ok");
        let events = child.events().await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload["x"], 7);
    }

    #[test]
    fn test_domain_event_new_assigns_id_and_now() {
        let before = jiff::Timestamp::now();
        let e = DomainEvent::new("X", json!({}));
        let after = jiff::Timestamp::now();
        assert!(e.at >= before && e.at <= after);
        assert_eq!(e.event_type, "X");
        // IDs from different calls differ.
        let e2 = DomainEvent::new("X", json!({}));
        assert_ne!(e.id, e2.id);
    }

    #[tokio::test]
    async fn test_default_publishers_and_composite_is_empty() {
        let mem = Arc::new(InMemoryEventPublisher::default());
        let composite = CompositePublisher::new(vec![mem]);
        assert!(!composite.is_empty());
        assert_eq!(composite.len(), 1);

        #[expect(
            clippy::default_constructed_unit_structs,
            reason = "explicitly exercises the Default impl for FluvioEventPublisher"
        )]
        let fluvio = FluvioEventPublisher::default();
        assert!(
            fluvio
                .publish(DomainEvent::new("Test", json!({})))
                .await
                .is_err()
        );

        // Delivered cache evicts oldest entries once it passes DELIVERED_CAP.
        let mut d = Delivered::default();
        let first = uuid::Uuid::new_v4();
        d.add((first, 0));
        for _ in 0..DELIVERED_CAP {
            d.add((uuid::Uuid::new_v4(), 0));
        }
        assert!(!d.has((first, 0)));
    }
}
