//! Part of [`super`]: events.

use super::*;

impl SchedulingService {
    /// Publish a domain event on this service's publisher (best effort, after a commit).
    pub(crate) async fn publish_event(&self, event: DomainEvent) -> Result<()> {
        self.publisher.publish(event).await
    }

    pub(crate) async fn publish_booked(&self, appt: &Appointment) {
        // A new booking gets its no-show probability, if the score is switched on and approved (CAP-12). It
        // only adds a task for a person; the booking is already made and nothing here can change it.
        // A switch that is set but unreadable is reported, and the assessment is not run.
        let switched_on = crate::noshow::NoShowService::switched_on().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the no-show switch is unreadable, so no assessment was made");
            false
        });
        if switched_on && let Some(n) = self.noshow() {
            n.assess(appt.id).await.log_warn("no-show assessment");
        }
        self.publisher
            .publish(DomainEvent::new(
                "AppointmentBooked",
                serde_json::json!({ "appointment_id": appt.id }),
            ))
            .await
            .log_warn("in-process event");
    }

    /// After an appointment was moved in place, its ride was for the old time (FR-86), and the patient gets a new one when
    /// they confirm the new time. After it became a phone or video visit it needs none (FND-108).
    pub(crate) async fn cancel_ride(&self, appointment_id: Uuid) {
        if let Some(t) = self.transport()
            && let Err(e) = t.on_cancelled(appointment_id).await
        {
            tracing::warn!(target: "pas::transport", "transport cancel failed: {e}");
        }
    }

    pub(crate) async fn publish_cancelled(&self, appt: &Appointment) {
        // The freed slot is offered to the next patient on standby, when offers are switched on (PILOT-8).
        if let Some(b) = self.backfill()
            && let Err(e) = b.on_cancelled(appt.id).await
        {
            tracing::warn!(target: "pas::backfill", "offer failed: {e}");
        }
        // A cancelled (or moved) appointment no longer needs its ride (CAP-15).
        if let Some(t) = self.transport()
            && let Err(e) = t.on_cancelled(appt.id).await
        {
            tracing::warn!(target: "pas::transport", "transport cancel failed: {e}");
        }
        self.publisher
            .publish(DomainEvent::new(
                "AppointmentCancelled",
                serde_json::json!({ "appointment_id": appt.id }),
            ))
            .await
            .log_warn("in-process event");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No database is reached: nothing that needs one is switched on.
    #[tokio::test]
    async fn an_event_reaches_the_publisher_once_with_its_name_and_appointment() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        let seen = Arc::new(crate::streaming::InMemoryEventPublisher::new());
        let svc = SchedulingService::new(pool, seen.clone());
        let id = Uuid::new_v4();
        svc.publish_event(DomainEvent::new(
            "AppointmentConfirmed",
            serde_json::json!({ "appointment_id": id }),
        ))
        .await
        .expect("published");
        let events = seen.events().await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "AppointmentConfirmed");
        assert_eq!(events[0].payload["appointment_id"], id.to_string());
    }

    #[tokio::test]
    async fn publish_booked_and_cancelled_swallow_downstream_errors() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://pas:pas@localhost:5432/pas")
            .expect("lazy pool");
        pool.close().await;
        let pub_: Arc<dyn EventPublisher> =
            Arc::new(crate::streaming::InMemoryEventPublisher::new());
        let state = crate::api::rest::AppState::new(pool, pub_);
        let svc = &state.scheduling;
        let start = jiff::Timestamp::now();
        let appt = Appointment::new(
            Uuid::new_v4(),
            start,
            crate::time::plus(start, jiff::SignedDuration::from_mins(30)).expect("end"),
        );

        // Unreadable PAS_NOSHOW_SCORE logs warning and does not panic.
        let prev = std::env::var("PAS_NOSHOW_SCORE").ok();
        // SAFETY: unit test restores env var before returning.
        unsafe { std::env::set_var("PAS_NOSHOW_SCORE", "maybe") };
        svc.publish_booked(&appt).await;
        // SAFETY: restore.
        unsafe {
            match prev {
                Some(v) => std::env::set_var("PAS_NOSHOW_SCORE", v),
                None => std::env::remove_var("PAS_NOSHOW_SCORE"),
            }
        }

        // Closed pool causes backfill + transport on_cancelled errors, both logged and swallowed.
        let prev_bf = std::env::var("PAS_BACKFILL_OFFERS").ok();
        // SAFETY: unit test restores env var before returning.
        unsafe { std::env::set_var("PAS_BACKFILL_OFFERS", "true") };
        svc.publish_cancelled(&appt).await;
        // SAFETY: restore.
        unsafe {
            match prev_bf {
                Some(v) => std::env::set_var("PAS_BACKFILL_OFFERS", v),
                None => std::env::remove_var("PAS_BACKFILL_OFFERS"),
            }
        }
    }
}
