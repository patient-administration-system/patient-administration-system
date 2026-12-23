ALTER TABLE rtt_clock_events DROP CONSTRAINT IF EXISTS fk_rtt_clock_events_pathway_id;
ALTER TABLE payments DROP CONSTRAINT IF EXISTS fk_payments_invoice_id;
ALTER TABLE invoices DROP CONSTRAINT IF EXISTS fk_invoices_account_id;
ALTER TABLE charges DROP CONSTRAINT IF EXISTS fk_charges_account_id;
ALTER TABLE transfers DROP CONSTRAINT IF EXISTS fk_transfers_to_bed_id;
ALTER TABLE transfers DROP CONSTRAINT IF EXISTS fk_transfers_from_bed_id;
ALTER TABLE transfers DROP CONSTRAINT IF EXISTS fk_transfers_admission_id;
ALTER TABLE discharges DROP CONSTRAINT IF EXISTS fk_discharges_admission_id;
ALTER TABLE bed_assignments DROP CONSTRAINT IF EXISTS fk_bed_assignments_encounter_id;
ALTER TABLE bed_assignments DROP CONSTRAINT IF EXISTS fk_bed_assignments_bed_id;
ALTER TABLE admissions DROP CONSTRAINT IF EXISTS fk_admissions_bed_id;
ALTER TABLE admissions DROP CONSTRAINT IF EXISTS fk_admissions_encounter_id;
ALTER TABLE slots DROP CONSTRAINT IF EXISTS fk_slots_schedule_id;
ALTER TABLE beds DROP CONSTRAINT IF EXISTS fk_beds_room_id;
ALTER TABLE rooms DROP CONSTRAINT IF EXISTS fk_rooms_ward_id;
ALTER TABLE wards DROP CONSTRAINT IF EXISTS fk_wards_facility_id;

ALTER TABLE accounts DROP CONSTRAINT IF EXISTS accounts_status_chk;
ALTER TABLE appointment_series DROP CONSTRAINT IF EXISTS appointment_series_status_chk;
ALTER TABLE appointments DROP CONSTRAINT IF EXISTS appointments_cancellation_reason_chk;
ALTER TABLE beds DROP CONSTRAINT IF EXISTS beds_status_chk;
ALTER TABLE consents DROP CONSTRAINT IF EXISTS consents_consent_type_chk;
ALTER TABLE consents DROP CONSTRAINT IF EXISTS consents_status_chk;
ALTER TABLE coverages DROP CONSTRAINT IF EXISTS coverages_kind_chk;
ALTER TABLE coverages DROP CONSTRAINT IF EXISTS coverages_status_chk;
ALTER TABLE encounters DROP CONSTRAINT IF EXISTS encounters_class_chk;
ALTER TABLE encounters DROP CONSTRAINT IF EXISTS encounters_status_chk;
ALTER TABLE generated_letters DROP CONSTRAINT IF EXISTS generated_letters_channel_chk;
ALTER TABLE generated_letters DROP CONSTRAINT IF EXISTS generated_letters_status_chk;
ALTER TABLE inbound_replies DROP CONSTRAINT IF EXISTS inbound_replies_modality_chk;
ALTER TABLE invoices DROP CONSTRAINT IF EXISTS invoices_status_chk;
ALTER TABLE payments DROP CONSTRAINT IF EXISTS payments_method_chk;
ALTER TABLE reminder_steps DROP CONSTRAINT IF EXISTS reminder_steps_channel_chk;
ALTER TABLE rtt_clock_events DROP CONSTRAINT IF EXISTS rtt_clock_events_kind_chk;
ALTER TABLE rtt_pathways DROP CONSTRAINT IF EXISTS rtt_pathways_status_chk;
ALTER TABLE schedules DROP CONSTRAINT IF EXISTS schedules_owner_kind_chk;
ALTER TABLE slots DROP CONSTRAINT IF EXISTS slots_status_chk;
ALTER TABLE upstream_inbox DROP CONSTRAINT IF EXISTS upstream_inbox_source_chk;
ALTER TABLE validation_items DROP CONSTRAINT IF EXISTS validation_items_asked_channel_chk;
ALTER TABLE waitlist_entries DROP CONSTRAINT IF EXISTS waitlist_entries_priority_chk;
ALTER TABLE waitlist_entries DROP CONSTRAINT IF EXISTS waitlist_entries_status_chk;

ALTER TABLE follow_up_tasks DROP CONSTRAINT IF EXISTS follow_up_tasks_check;
ALTER TABLE follow_up_tasks ADD CONSTRAINT follow_up_tasks_check
    CHECK ((((outcome IS NULL) AND (closed_by IS NULL) AND (closed_at IS NULL)) OR ((outcome IS NOT NULL) AND (closed_at IS NOT NULL) AND (length(btrim(closed_by)) > 0))));
ALTER TABLE identity_proofings DROP CONSTRAINT IF EXISTS identity_proofings_check;
ALTER TABLE identity_proofings ADD CONSTRAINT identity_proofings_check
    CHECK ((((revoked_at IS NULL) AND (revoked_by IS NULL)) OR ((revoked_at IS NOT NULL) AND (length(btrim(revoked_by)) > 0))));
ALTER TABLE interpreter_requests DROP CONSTRAINT IF EXISTS interpreter_requests_check;
ALTER TABLE interpreter_requests ADD CONSTRAINT interpreter_requests_check
    CHECK ((((status = 'confirmed') AND (confirmed_at IS NOT NULL) AND (length(btrim(confirmed_by)) > 0)) OR ((status = 'requested') AND (confirmed_at IS NULL) AND (confirmed_by IS NULL)) OR ((status = 'cancelled') AND (((confirmed_at IS NULL) AND (confirmed_by IS NULL)) OR ((confirmed_at IS NOT NULL) AND (length(btrim(confirmed_by)) > 0))))));
ALTER TABLE message_experiments DROP CONSTRAINT IF EXISTS message_experiments_check;
ALTER TABLE message_experiments ADD CONSTRAINT message_experiments_check
    CHECK ((((stopped_at IS NULL) AND (stopped_by IS NULL)) OR ((stopped_at IS NOT NULL) AND (length(btrim(stopped_by)) > 0))));
ALTER TABLE patient_communication_profiles DROP CONSTRAINT IF EXISTS patient_communication_profiles_needs_review_chk;
ALTER TABLE patient_communication_profiles ADD CONSTRAINT patient_communication_profiles_needs_review_chk
    CHECK ((((needs_reviewed_at IS NULL) AND (needs_reviewed_by IS NULL)) OR ((needs_reviewed_at IS NOT NULL) AND (length(btrim(needs_reviewed_by)) > 0))));
ALTER TABLE patient_communication_profiles DROP CONSTRAINT IF EXISTS patient_communication_profiles_interpreter_chk;
ALTER TABLE patient_communication_profiles ADD CONSTRAINT patient_communication_profiles_interpreter_chk
    CHECK ((((interpreter_kind IS NULL) AND (interpreter_language IS NULL)) OR ((interpreter_kind = 'spoken') AND ((length(btrim(interpreter_language)) >= 2) AND (length(btrim(interpreter_language)) <= 35))) OR ((interpreter_kind = ANY (ARRAY['bsl', 'deafblind'])) AND (interpreter_language IS NULL))));
ALTER TABLE pifu_episodes DROP CONSTRAINT IF EXISTS pifu_episodes_check1;
ALTER TABLE pifu_episodes ADD CONSTRAINT pifu_episodes_check1
    CHECK (((status = 'closed') = ((closed_at IS NOT NULL) AND (length(btrim(closed_by)) > 0))));
ALTER TABLE print_batches DROP CONSTRAINT IF EXISTS print_batches_check;
ALTER TABLE print_batches ADD CONSTRAINT print_batches_check
    CHECK ((((sent_at IS NULL) AND (sent_by IS NULL)) OR ((sent_at IS NOT NULL) AND (length(btrim(sent_by)) > 0))));
ALTER TABLE still_needed_checks DROP CONSTRAINT IF EXISTS still_needed_checks_check;
ALTER TABLE still_needed_checks ADD CONSTRAINT still_needed_checks_check
    CHECK ((((answer IS NULL) AND (recorded_by IS NULL) AND (answered_at IS NULL)) OR ((answer IS NOT NULL) AND (answered_at IS NOT NULL) AND (length(btrim(recorded_by)) > 0))));
ALTER TABLE support_flags DROP CONSTRAINT IF EXISTS support_flags_check;
ALTER TABLE support_flags ADD CONSTRAINT support_flags_check
    CHECK ((((resolved_at IS NULL) AND (resolved_by IS NULL) AND (outcome IS NULL)) OR ((resolved_at IS NOT NULL) AND (outcome IS NOT NULL) AND (length(btrim(resolved_by)) > 0))));
ALTER TABLE validation_items DROP CONSTRAINT IF EXISTS validation_items_check;
ALTER TABLE validation_items ADD CONSTRAINT validation_items_check
    CHECK (((state <> ALL (ARRAY['kept', 'removed', 'reinstated'])) OR ((length(btrim(decided_by)) > 0) AND (decided_at IS NOT NULL))));
ALTER TABLE waitlist_entries DROP CONSTRAINT IF EXISTS waitlist_entries_clinical_priority_chk;
ALTER TABLE waitlist_entries ADD CONSTRAINT waitlist_entries_clinical_priority_chk
    CHECK ((((clinical_priority IS NULL) AND (clinical_priority_set_by IS NULL) AND (clinical_priority_review_by IS NULL)) OR ((clinical_priority = ANY (ARRAY['P1a', 'P1b', 'P2', 'P3', 'P4', 'P5', 'P6'])) AND (length(btrim(clinical_priority_set_by)) > 0) AND (clinical_priority_review_by IS NOT NULL))));
ALTER TABLE waitlist_entries DROP CONSTRAINT IF EXISTS waitlist_entries_follow_up_target_chk;
ALTER TABLE waitlist_entries ADD CONSTRAINT waitlist_entries_follow_up_target_chk
    CHECK ((((follow_up_target IS NULL) AND (follow_up_target_set_by IS NULL)) OR ((follow_up_target IS NOT NULL) AND (length(btrim(follow_up_target_set_by)) > 0))));
