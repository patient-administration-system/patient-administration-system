//! What the PAS does when something goes wrong half way, where no other test had been (FND-69). Needs PostgreSQL:
//! `cargo test -- --ignored`.

use crate::common;

use async_trait::async_trait;
use patient_administration_system::api::rest::AppState;
use patient_administration_system::db::repositories::audit::UserContext;
use patient_administration_system::db::repositories::facility::{
    FacilityRepository, RoomRepository, WardRepository,
};
use patient_administration_system::db::sql::{Conn, Stmt};
use patient_administration_system::error::Error;
use patient_administration_system::models::appointment::CancellationReason;
use patient_administration_system::models::facility::{Facility, Room, Ward};
use patient_administration_system::transport::{
    TransportClient, TransportConfirmation, TransportRequest,
};
use patient_administration_system::upstream::{Person, StubPersonClient};
use patient_administration_system::writeback::{ReplyAction, ReplyRequest};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

fn sys() -> UserContext {
    UserContext::system()
}

async fn state() -> AppState {
    common::build_state(&common::database_url().unwrap()).await
}

/// A provider that refuses every ride; before it answers, the patient cancels when `cancels` holds an appointment.
#[derive(Default)]
struct Refusing {
    cancels: OnceLock<(AppState, Uuid)>,
}

#[async_trait]
impl TransportClient for Refusing {
    async fn book(
        &self,
        _: &TransportRequest,
    ) -> patient_administration_system::Result<TransportConfirmation> {
        if let Some((s, appointment)) = self.cancels.get() {
            s.scheduling
                .cancel(*appointment, CancellationReason::PatientRequest, &sys())
                .await?;
        }
        Err(Error::upstream("no vehicle"))
    }
    async fn cancel(&self, _: &str) -> patient_administration_system::Result<()> {
        panic!("there is no ride to cancel");
    }
}

/// A patient who may have a ride, with a booked appointment that is not confirmed yet.
async fn booked(client: Arc<Refusing>) -> (AppState, Uuid, Uuid) {
    let person = Uuid::new_v4();
    let data = serde_json::json!({
        "name": { "given": "Ada", "family": "Lovelace" },
        "addresses": [{ "line": ["12 Mill Lane"], "city": "Cardiff", "postal_code": "CF10 1AA" }],
    });
    let people = StubPersonClient::new();
    people.insert(Person {
        id: person,
        data: data.as_object().unwrap().clone(),
    });
    let s = state()
        .await
        .with_person_client(Arc::new(people))
        .with_transport_client(client);
    s.transport
        .set_eligible(person, "Dr A", "criteria met", &sys())
        .await
        .unwrap();
    s.transport
        .record_consent(person, "Nurse B", "lawful basis", &sys())
        .await
        .unwrap();
    let schedule = common::new_schedule(&s.db).await.id;
    let slot = common::free_slot(&s.db, schedule, 4).await;
    let a = s.scheduling.book_slot(slot.id, person, &sys()).await;
    (s, person, a.unwrap().id)
}

async fn confirm(s: &AppState, person: Uuid, appointment: Uuid) {
    let reply = ReplyRequest {
        message_id: format!("fnd69-{}", Uuid::new_v4()),
        action: ReplyAction::Confirm,
        appointment_id: appointment,
        person_id: person,
        channel: Some("sms".into()),
        barrier_code: None,
        new_slot_id: None,
        modality: None,
        received_at: None,
    };
    let answer = s.writeback.apply(reply, &sys()).await.unwrap();
    assert_eq!(answer.reject_reason, None);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_ride_refused_after_the_patient_cancelled_needs_no_call() {
    let client = Arc::new(Refusing::default());
    let (s, person, a) = booked(client.clone()).await;
    assert!(client.cancels.set((s.clone(), a)).is_ok());
    confirm(&s, person, a).await;
    let ride = s.transport.booking_for(a).await.unwrap().unwrap();
    assert_eq!(ride.status, "cancelled", "not failed: nobody is waiting");
    assert!(!common::call_is_open(&s.db, a, "transport_failed").await);
    // The answer is kept, so the disclosure list knows that the provider was asked.
    let told =
        s.db.one(Stmt::new(
            "SELECT 1 AS x FROM transport_bookings WHERE id = $1 AND last_error IS NOT NULL",
            [ride.id.into()],
        ))
        .await
        .unwrap();
    assert!(told.is_some());
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_ride_cut_off_and_then_not_allowed_is_given_to_a_person() {
    let (s, person, a) = booked(Arc::default()).await;
    confirm(&s, person, a).await;
    let ride = s.transport.booking_for(a).await.unwrap().unwrap();
    assert_eq!(ride.status, "failed");
    // As if the server had stopped before the answer, and the patient then took back the consent.
    s.db.run(Stmt::new(
        "UPDATE transport_bookings SET status = 'requested', last_error = NULL, \
         updated_at = now() - interval '1 hour' WHERE id = $1",
        [ride.id.into()],
    ))
    .await
    .unwrap();
    s.transport.withdraw_consent(person, &sys()).await.unwrap();
    for _ in 0..50 {
        if s.transport.settle().await.unwrap() == Default::default() {
            break;
        }
    }
    let ride = s.transport.booking_for(a).await.unwrap().unwrap();
    assert_eq!(ride.status, "failed", "the address is not sent again");
    assert!(common::call_is_open(&s.db, a, "transport_failed").await);
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_room_code_on_two_wards_is_not_guessed() {
    let s = state().await;
    let tag = Uuid::new_v4().simple().to_string()[..8].to_string();
    let mut facility = Facility::new("F".into(), format!("F{tag}"), Default::default());
    facility.active = true;
    let facility = FacilityRepository::create(&s.db, &facility).await.unwrap();
    let mut rooms = Vec::new();
    for n in 1..=2 {
        let ward = Ward::new(facility.id, "W".into(), format!("W{n}{tag}"), 4);
        let ward = WardRepository::create(&s.db, &ward).await.unwrap();
        let room = Room::new(ward.id, "R".into(), format!("R{tag}"));
        rooms.push(RoomRepository::create(&s.db, &room).await.unwrap().id);
    }
    let code = format!("R{tag}");
    let either = RoomRepository::find_by_location(&s.db, None, &code).await;
    assert!(matches!(either, Err(Error::Conflict(_))), "{either:?}");
    let ward = format!("W2{tag}");
    let named = RoomRepository::find_by_location(&s.db, Some(&ward), &code).await;
    assert_eq!(named.unwrap().map(|r| r.id), Some(rooms[1]));
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn a_text_is_held_in_the_quiet_hours_and_what_is_read_at_will_is_not() {
    use patient_administration_system::clock::FixedClock;
    use patient_administration_system::communication::consent::QuietHours;
    use patient_administration_system::models::communication::DeliveryChannel::{Portal, Sms};
    for (time, held) in [
        ("2026-11-03T02:00:00Z", true),
        ("2026-11-03T12:00:00Z", false),
    ] {
        let s = state()
            .await
            .with_clock(FixedClock::at(time.parse().unwrap()))
            .with_quiet_hours(QuietHours::parse("21:00-08:00").ok());
        let messages = &s.communication;
        assert_eq!(messages.held_now(Sms).await.unwrap(), held, "{time}");
        assert!(!messages.held_now(Portal).await.unwrap(), "{time}");
    }
}
