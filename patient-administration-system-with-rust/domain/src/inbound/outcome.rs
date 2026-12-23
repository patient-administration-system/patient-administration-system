//! What became of an inbound text (PILOT-4), as it is stored, answered and shown to staff.

use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

crate::string_enum! {
    /// What became of an inbound text.
    pub enum TextOutcome {
        /// The confirm, cancel or rebook was done.
        Applied = "applied",
        /// It was understood but could not be done; the patient is told.
        Rejected = "rejected",
        /// A question went back (which appointment, or which time).
        Asked = "asked",
        /// A person has to act on it.
        NeedsStaff = "needs_staff",
        Stop = "stop",
        Start = "start",
        Help = "help",
        /// Not understood.
        Unknown = "unknown",
        /// The number matches nobody.
        Unmatched = "unmatched",
        /// The number matches more than one person.
        AmbiguousNumber = "ambiguous_number",
        /// A confirm or cancel with no reminded appointment to apply it to.
        NoOpenReminder = "no_open_reminder",
        /// A kind of message (surveys) was refused (TSC-11).
        StopKind = "stop_kind",
        /// A refused kind of message was taken again.
        StartKind = "start_kind",
    }
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct InboundOutcome {
    pub message_id: String,
    pub outcome: TextOutcome,
    pub intent: String,
    /// What to text back, or none (never to an unmatched or shared number).
    #[schema(required = true)]
    pub reply_text: Option<String>,
    #[schema(required = true)]
    pub language: Option<String>,
    #[schema(required = true)]
    pub person_id: Option<Uuid>,
    #[schema(required = true)]
    pub appointment_id: Option<Uuid>,
    pub duplicate: bool,
}

/// A row for the staff list.
#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct StaffItem {
    pub id: Uuid,
    pub received_at: Timestamp,
    pub outcome: TextOutcome,
    pub intent: String,
    #[schema(required = true)]
    pub person_id: Option<Uuid>,
    #[schema(required = true)]
    pub appointment_id: Option<Uuid>,
    /// The patient's words. Staff need them to act; they are personal data (see the inventory).
    pub body: String,
}
