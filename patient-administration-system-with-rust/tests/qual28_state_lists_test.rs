//! QUAL-28: the values the code accepts for a state column are exactly the values its CHECK constraint
//! allows. Needs PostgreSQL: `cargo test -- --ignored`.
//!
//! A code list that gains a value the database refuses turns a valid request into a 500; a constraint that
//! gains a value the code does not know lets rows in that the code then misreads. Either way this fails,
//! naming the column and the difference. Add a row here for every new state column with a code-side list.

use crate::common;

use patient_administration_system::db::row::RowExt;
use patient_administration_system::db::sql::{Conn, Stmt};
use std::collections::BTreeSet;

use patient_administration_system::models::appointment::{
    BarrierCode, CancelledBy, ConversionState, Modality,
};
use patient_administration_system::models::communication::{
    OptOutChannel, OptOutSource, OptionalKind, TemplateKind,
};
use patient_administration_system::{
    backfill, clinic_templates, clinical_priority, communication, contact, follow_up, identity,
    inbound, interpreter, list_validation, noshow, pifu, proxy, receipts, referrals, scheduling,
    standby, subscriptions, support, suspicions, tolerance, transport, triage, waits, writeback,
};

/// The quoted values in a CHECK constraint, e.g. `status = ANY (ARRAY['a'::text, 'b'::text])` gives {a, b}.
async fn allowed(
    db: &patient_administration_system::db::sql::Pool,
    constraint: &str,
) -> BTreeSet<String> {
    let def: String = db
        .one(Stmt::new(
            "SELECT pg_get_constraintdef(oid) AS def FROM pg_constraint WHERE conname = $1",
            [constraint.into()],
        ))
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("no constraint {constraint}"))
        .col("def")
        .unwrap();
    def.split('\'')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect()
}

const STATE_CONSTRAINTS: &[(&str, &[&str])] = &[
    ("referrals_status_chk", referrals::ReferralStatus::NAMES),
    ("referrals_source_chk", referrals::ReferralSource::NAMES),
    ("support_flags_kind_check", support::SupportKind::NAMES),
    (
        "support_flags_outcome_check",
        support::SupportOutcome::NAMES,
    ),
    (
        "follow_up_tasks_outcome_check",
        follow_up::TaskOutcome::NAMES,
    ),
    ("identity_proofings_method_check", &identity::METHODS),
    ("message_receipts_event_check", &receipts::EVENTS),
    ("message_optouts_channel_check", OptOutChannel::NAMES),
    ("message_optouts_source_check", OptOutSource::NAMES),
    ("message_kind_refusals_kind_check", OptionalKind::NAMES),
    ("message_kind_refusals_source_check", OptOutSource::NAMES),
    ("template_message_kinds_kind_check", TemplateKind::NAMES),
    (
        "staff_absences_owner_kind_check",
        patient_administration_system::absences::AbsentKind::NAMES,
    ),
    (
        "work_views_kind_check",
        patient_administration_system::work_queue::WorkKind::NAMES,
    ),
    ("still_needed_checks_answer_check", &waits::ANSWERS),
    (
        "whatsapp_optins_source_check",
        &communication::whatsapp::SOURCES,
    ),
    (
        "patient_communication_profiles_accessibility_needs_check",
        &contact::ACCESSIBILITY_NEEDS,
    ),
    (
        "patient_communication_profiles_preferred_channel_check",
        &contact::CHANNELS,
    ),
    // Added with the second pass over the lists that already existed in code.
    ("chk_slots_slot_type", &clinic_templates::SLOT_TYPES),
    (
        "interpreter_requests_kind_check",
        interpreter::InterpreterKind::NAMES,
    ),
    (
        "interpreter_requests_status_check",
        interpreter::InterpreterStatus::NAMES,
    ),
    ("pifu_requests_channel_check", pifu::RequestChannel::NAMES),
    ("pifu_requests_route_check", pifu::RequestRoute::NAMES),
    ("pifu_episodes_status_check", pifu::EpisodeStatus::NAMES),
    (
        "validation_campaigns_status_check",
        list_validation::CampaignStatus::NAMES,
    ),
    (
        "validation_items_state_check",
        list_validation::ItemState::NAMES,
    ),
    (
        "slot_releases_release_class_check",
        patient_administration_system::models::appointment::ReleaseClass::NAMES,
    ),
    ("slot_releases_status_check", standby::ReleaseStatus::STORED),
    ("slot_offers_status_check", backfill::SlotOfferStatus::NAMES),
    (
        "reminder_steps_outcome_check",
        communication::ladder::StepOutcome::NAMES,
    ),
    (
        "staff_call_tasks_call_outcome_check",
        communication::ladder::CallOutcome::NAMES,
    ),
    ("noshow_reviews_kind_check", noshow::ReviewKind::NAMES),
    ("noshow_reviews_outcome_check", noshow::ReviewOutcome::NAMES),
    ("noshow_rollout_stage_check", noshow::RolloutStage::NAMES),
    (
        "appointments_status_chk",
        patient_administration_system::models::appointment::AppointmentStatus::NAMES,
    ),
    ("tolerances_scope_kind_check", tolerance::ScopeKind::NAMES),
    (
        "tolerance_alerts_scope_kind_check",
        tolerance::ScopeKind::NAMES,
    ),
    ("inbound_texts_outcome_check", inbound::TextOutcome::NAMES),
    (
        "suspected_conditions_stop_reason_check",
        suspicions::StopReason::NAMES,
    ),
    (
        "transport_bookings_status_check",
        transport::BookingStatus::NAMES,
    ),
    (
        "subscriptions_status_check",
        subscriptions::SubscriptionState::NAMES,
    ),
    ("proxy_authorities_scopes_check", &proxy::SCOPES),
    ("proxy_authorities_basis_check", &proxy::BASES),
    ("triage_assessments_category_check", &triage::CATEGORIES),
    ("triage_assessments_triage_system_check", &triage::SYSTEMS),
    (
        "waitlist_entries_clinical_priority_chk",
        &clinical_priority::CODES,
    ),
    ("appointments_modality_chk", Modality::NAMES),
    ("appointments_conversion_state_chk", ConversionState::NAMES),
    ("appointments_cancelled_by_chk", CancelledBy::NAMES),
    ("appointments_barrier_code_chk", BarrierCode::NAMES),
    ("appointments_conversion_barrier_chk", BarrierCode::NAMES),
    (
        "inbound_replies_action_check",
        writeback::ReplyAction::NAMES,
    ),
    (
        "inbound_replies_status_check",
        writeback::ReplyStatus::NAMES,
    ),
    (
        "slot_proposals_status_check",
        scheduling::ProposalStatus::NAMES,
    ),
    (
        "subscriptions_topic_check",
        subscriptions::SubscriptionTopic::NAMES,
    ),
    (
        "subscription_deliveries_status_check",
        subscriptions::DeliveryStatus::NAMES,
    ),
    (
        "staff_call_tasks_reason_check",
        communication::ladder::CallReason::NAMES,
    ),
];

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_code_side_state_list_matches_its_check_constraint() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let mut drift = Vec::new();
    for (constraint, code) in STATE_CONSTRAINTS {
        let db = allowed(&state.db, constraint).await;
        let code: BTreeSet<String> = code.iter().map(|s| s.to_string()).collect();
        if db != code {
            drift.push(format!(
                "{constraint}: only in the code {:?}, only in the database {:?}",
                code.difference(&db).collect::<Vec<_>>(),
                db.difference(&code).collect::<Vec<_>>()
            ));
        }
    }
    assert!(drift.is_empty(), "{drift:#?}");
}

/// `slot_releases.status` stores every release status except the derived `expired`.
#[test]
fn release_status_stores_all_but_expired() {
    let derived: Vec<&str> = standby::ReleaseStatus::NAMES
        .iter()
        .copied()
        .filter(|n| !standby::ReleaseStatus::STORED.contains(n))
        .collect();
    assert_eq!(derived, [standby::ReleaseStatus::Expired.as_str()]);
}
