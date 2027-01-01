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
    inbound, interpreter, list_validation, noshow, pifu, proxy, receipts, referrals, retention,
    scheduling, standby, subscriptions, support, suspicions, tolerance, transport, triage, waits,
    writeback,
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
    (
        "retention_dispositions_class_check",
        retention::RecordClass::NAMES,
    ),
    (
        "retention_dispositions_decision_check",
        retention::Decision::NAMES,
    ),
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
    (
        "message_receipts_event_check",
        receipts::ReceiptEvent::NAMES,
    ),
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
        "interpreter_requests_language_chk",
        interpreter::InterpreterKind::NAMES,
    ),
    (
        "interpreter_cancellations_kind_check",
        interpreter::InterpreterKind::NAMES,
    ),
    (
        "interpreter_cancellations_language_chk",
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
    // Added 2026-12-12: constraints whose code-side list already existed but was not checked here.
    (
        "work_items_kind_check",
        patient_administration_system::work_queue::WorkKind::NAMES,
    ),
    (
        "work_items_status_check",
        patient_administration_system::work_queue::WorkStatus::NAMES,
    ),
    (
        "unreached_call_outcomes_outcome_check",
        patient_administration_system::work_queue::PhoneOutcome::NAMES,
    ),
    ("referrals_triage_chk", referrals::TriageOutcome::NAMES),
    (
        "patient_communication_profiles_interpreter_chk",
        interpreter::InterpreterKind::NAMES,
    ),
    ("validation_items_answer_check", &list_validation::ANSWERS),
    (
        "bed_reservations_reason_chk",
        patient_administration_system::adt::ReleaseReason::NAMES,
    ),
    (
        "bed_occupancy_events_event_check",
        patient_administration_system::adt::OccupancyEventKind::NAMES,
    ),
    (
        "work_items_subject_kind_check",
        patient_administration_system::work_queue::SubjectKind::NAMES,
    ),
    (
        "job_leases_last_outcome_check",
        patient_administration_system::jobs::LastOutcome::NAMES,
    ),
    (
        "reply_tokens_consumed_action_check",
        patient_administration_system::reply_links::ConsumedAction::NAMES,
    ),
    (
        "inbound_texts_pending_intent_check",
        patient_administration_system::reply_links::ConsumedAction::NAMES,
    ),
    (
        "inbound_texts_intent_check",
        &patient_administration_system::inbound::INTENT_WORDS,
    ),
    (
        "export_jobs_status_check",
        patient_administration_system::exports::Status::NAMES,
    ),
    (
        "reminder_steps_step_check",
        communication::ladder::Step::NAMES,
    ),
    (
        "hl7_inbound_messages_ack_code_check",
        patient_administration_system::hl7v2::ack::AckCode::NAMES,
    ),
    (
        "hl7_inbound_messages_state_check",
        patient_administration_system::hl7v2::dedupe::DedupeState::NAMES,
    ),
    (
        "idempotency_keys_state_check",
        patient_administration_system::api::rest::idempotency::IdempotencyState::NAMES,
    ),
    // Added 2026-12-23: the columns that had no rule at all (FND-105).
    ("inbound_replies_modality_chk", Modality::NAMES),
    (
        "accounts_status_chk",
        patient_administration_system::models::billing::AccountStatus::NAMES,
    ),
    (
        "appointment_series_status_chk",
        patient_administration_system::models::appointment_series::SeriesStatus::NAMES,
    ),
    (
        "appointments_cancellation_reason_chk",
        patient_administration_system::models::appointment::CancellationReason::NAMES,
    ),
    (
        "beds_status_chk",
        patient_administration_system::models::facility::BedStatus::NAMES,
    ),
    (
        "consents_consent_type_chk",
        patient_administration_system::models::consent::ConsentType::NAMES,
    ),
    (
        "consents_status_chk",
        patient_administration_system::models::consent::ConsentStatus::NAMES,
    ),
    (
        "coverages_kind_chk",
        patient_administration_system::models::coverage::CoverageKind::NAMES,
    ),
    (
        "coverages_status_chk",
        patient_administration_system::models::coverage::CoverageStatus::NAMES,
    ),
    (
        "encounters_class_chk",
        patient_administration_system::models::encounter::EncounterClass::NAMES,
    ),
    (
        "encounters_status_chk",
        patient_administration_system::models::encounter::EncounterStatus::NAMES,
    ),
    (
        "generated_letters_channel_chk",
        patient_administration_system::models::communication::DeliveryChannel::NAMES,
    ),
    (
        "generated_letters_status_chk",
        patient_administration_system::models::communication::LetterStatus::NAMES,
    ),
    (
        "invoices_status_chk",
        patient_administration_system::models::billing::InvoiceStatus::NAMES,
    ),
    (
        "payments_method_chk",
        patient_administration_system::models::billing::PaymentMethod::NAMES,
    ),
    (
        "reminder_steps_channel_chk",
        patient_administration_system::models::communication::DeliveryChannel::NAMES,
    ),
    (
        "rtt_clock_events_kind_chk",
        patient_administration_system::models::rtt::RTTEventKind::NAMES,
    ),
    (
        "rtt_pathways_status_chk",
        patient_administration_system::models::rtt::RTTStatus::NAMES,
    ),
    (
        "schedules_owner_kind_chk",
        &patient_administration_system::db::repositories::schedule::owner_kind::NAMES,
    ),
    (
        "slots_status_chk",
        patient_administration_system::models::schedule::SlotStatus::NAMES,
    ),
    (
        "upstream_inbox_source_chk",
        &patient_administration_system::api::rest::upstream_proxy::MERGE_SOURCES,
    ),
    (
        "validation_items_asked_channel_chk",
        &list_validation::CHANNELS,
    ),
    (
        "waitlist_entries_priority_chk",
        patient_administration_system::models::waitlist::Priority::NAMES,
    ),
    (
        "waitlist_entries_status_chk",
        patient_administration_system::models::waitlist::WaitlistStatus::NAMES,
    ),
];

/// Lists the code builds rather than declares, compared the same way.
fn computed_lists() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        (
            "person_demographics_age_band_check",
            patient_administration_system::analytics::AGE_BANDS.to_vec(),
        ),
        (
            "suspected_conditions_booking_priority_check",
            patient_administration_system::models::waitlist::Priority::ALL
                .iter()
                .map(|p| p.as_str())
                .collect(),
        ),
        (
            "patient_communication_profiles_mobile_verification_method_check",
            contact::VERIFICATION_METHODS.to_vec(),
        ),
        (
            "work_views_queue_check",
            patient_administration_system::work_queue::WorkKind::queues().to_vec(),
        ),
    ]
}

#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_computed_state_list_matches_its_check_constraint() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    for (constraint, code) in computed_lists() {
        let code: BTreeSet<String> = code.iter().map(|s| s.to_string()).collect();
        assert_eq!(code, allowed(&state.db, constraint).await, "{constraint}");
    }
}

/// List constraints with no code-side list yet (QUAL-28, `tasks.md`). All list constraints are now checked.
const NOT_YET_CHECKED: &[&str] = &[];

/// Every CHECK constraint that is a list of words is either compared with its code-side list above or named in
/// `NOT_YET_CHECKED`, so a new one cannot go unchecked by accident, and a checked one is not also listed.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_list_constraint_is_checked_or_named_as_not_yet() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let rows = state
        .db
        .all(Stmt::text(
            "SELECT conname::text AS name FROM pg_constraint \
             WHERE contype = 'c' AND pg_get_constraintdef(oid) LIKE '%ANY (ARRAY[%'"
                .to_string(),
        ))
        .await
        .unwrap();
    let lists: BTreeSet<String> = rows.iter().map(|r| r.col("name").unwrap()).collect();
    let checked: BTreeSet<String> = STATE_CONSTRAINTS
        .iter()
        .map(|(c, _)| c.to_string())
        .chain(std::iter::once(
            "reasonable_adjustments_category_check".to_string(),
        ))
        .chain(computed_lists().into_iter().map(|(c, _)| c.to_string()))
        .collect();
    let named: BTreeSet<String> = NOT_YET_CHECKED.iter().map(|c| c.to_string()).collect();
    let unaccounted: Vec<_> = lists
        .difference(&checked)
        .filter(|c| !named.contains(*c))
        .collect();
    assert!(
        unaccounted.is_empty(),
        "list constraints neither checked nor named: {unaccounted:?}"
    );
    let both: Vec<_> = checked.intersection(&named).collect();
    assert!(
        both.is_empty(),
        "checked and also named as not yet: {both:?}"
    );
    let gone: Vec<_> = named.difference(&lists).collect();
    assert!(
        gone.is_empty(),
        "named but no longer in the database: {gone:?}"
    );
}

/// Columns named like a state or a kind that hold something else, each with the reason they have no list.
const NOT_A_LIST: &[(&str, &str)] = &[
    ("admissions.reason", "words a person wrote"),
    ("appointment_series.reason", "words a person wrote"),
    ("appointment_series.service_type", "a service's name"),
    ("appointments.reason", "words a person wrote"),
    ("appointments.service_type", "a service's name"),
    (
        "audit_log.action",
        "an open list, written by the server only and never read back as a state",
    ),
    (
        "audit_log.entity_type",
        "an open list, written by the server only and never read back as a state",
    ),
    ("consents.method", "words a person wrote"),
    ("consents.purpose", "words a person wrote"),
    ("coverages.relationship", "the payer's own word"),
    ("encounters.reason", "words a person wrote"),
    ("export_files.resource_type", "a FHIR type's name"),
    ("follow_up_policies.service_type", "a service's name"),
    ("follow_up_tasks.service_type", "a service's name"),
    ("idempotency_keys.content_type", "a media type"),
    (
        "inbound_replies.channel",
        "the gateway's own word for the channel",
    ),
    (
        "inbound_replies.reject_reason",
        "a refusal's code, some with the state it found",
    ),
    (
        "message_experiment_assignments.variant",
        "a name the experiment gives",
    ),
    (
        "message_experiment_variants.variant",
        "a name the experiment gives",
    ),
    ("messaging_pause.reason", "words a person wrote"),
    ("noshow_live_periods.service_type", "a service's name"),
    ("noshow_rollout.service_type", "a service's name"),
    ("outbox_dead_letters.event_type", "an event's name"),
    ("outbox_events.event_type", "an event's name"),
    (
        "patient_communication_profiles.alternate_relationship",
        "words a person wrote",
    ),
    (
        "person_demographics.source",
        "the name of a file or a system",
    ),
    ("pifu_episodes.service_type", "a service's name"),
    ("proxy_authorities.relationship", "words a person wrote"),
    ("record_holds.reason", "words a person wrote"),
    ("record_holds.release_reason", "words a person wrote"),
    ("referrals.reason", "words a person wrote"),
    ("retention_dispositions.reason", "words a person wrote"),
    ("rtt_clock_events.reason", "words a person wrote"),
    ("schedules.service_type", "a service's name"),
    ("slot_releases.service_type", "a service's name"),
    ("standby_entries.service_type", "a service's name"),
    ("subscription_deliveries.event_type", "an event's name"),
    (
        "suspected_conditions.subtype",
        "a condition's own list, in configuration",
    ),
    ("transfers.reason", "words a person wrote"),
    ("transport_consents.basis", "words a person wrote"),
    ("transport_eligibility.basis", "words a person wrote"),
    ("validation_campaigns.service_type", "a service's name"),
    ("validation_items.not_asked_reason", "words a person wrote"),
    ("virtual_ok_services.service_type", "a service's name"),
    ("work_views.shared_with_role", "a role's name"),
];

/// FND-105: the search starts from the columns, so a state column with no rule at all is found. A new one gets a
/// rule, or a place in `NOT_A_LIST` with the reason.
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn every_state_column_has_a_rule_or_a_reason() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let rows = state
        .db
        .all(Stmt::text(
            "SELECT c.table_name || '.' || c.column_name AS name FROM information_schema.columns c \
             JOIN information_schema.tables t USING (table_schema, table_name) \
             WHERE c.table_schema = 'public' AND t.table_type = 'BASE TABLE' AND c.data_type = 'text' \
             AND c.table_name <> '_sqlx_migrations' \
             AND c.column_name ~ '(status|state|kind|type|class|outcome|reason|channel|decision|answer|priority|source|event|action|category|method|basis|triage|direction|result|topic|relationship|phase|purpose|severity|variant|role|mode|modality|stage)$' \
             AND NOT EXISTS (SELECT 1 FROM pg_constraint k JOIN pg_attribute a \
                             ON a.attrelid = k.conrelid AND a.attnum = ANY (k.conkey) \
                             WHERE k.contype = 'c' AND k.conrelid = quote_ident(c.table_name)::regclass \
                             AND a.attname = c.column_name AND pg_get_constraintdef(k.oid) ~ 'ARRAY\\[| = ''')"
                .to_string(),
        ))
        .await
        .unwrap();
    let without: BTreeSet<String> = rows.iter().map(|r| r.col("name").unwrap()).collect();
    let named: BTreeSet<String> = NOT_A_LIST.iter().map(|(c, _)| c.to_string()).collect();
    let missing: Vec<_> = without.difference(&named).collect();
    assert!(
        missing.is_empty(),
        "state columns with no rule: {missing:?}"
    );
    let stale: Vec<_> = named.difference(&without).collect();
    assert!(stale.is_empty(), "these have a rule or are gone: {stale:?}");
}

/// Every category of the reasonable-adjustment catalogue is one the table accepts, and every category the table
/// accepts has at least one code (a category with none could never be recorded).
#[tokio::test]
#[ignore = "requires PostgreSQL (DATABASE_URL); run with `cargo test -- --ignored`"]
async fn the_adjustment_catalogue_uses_exactly_the_categories_the_table_accepts() {
    let state = common::build_state(&common::database_url().unwrap()).await;
    let db = allowed(&state.db, "reasonable_adjustments_category_check").await;
    let code: BTreeSet<String> = patient_administration_system::adjustments::CATALOGUE
        .iter()
        .map(|(category, _, _)| category.to_string())
        .collect();
    assert_eq!(code, db);
}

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
