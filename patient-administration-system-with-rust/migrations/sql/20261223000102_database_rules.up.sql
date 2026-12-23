-- FND-104: a rule that asks for a named person refuses a missing name (the length of a missing name is unknown, and
-- PostgreSQL lets an unknown through).
-- FND-105, QUAL-28: every column that holds a state or a kind takes the words the code knows and no other.
-- FND-106: a ward, a room, a bed, a slot, a stay and a bill belong to something that is there.
--
-- Each rule is added for new and changed rows first, and then checked against the rows that are there. Rows that do not
-- keep it do not stop the upgrade: the rule stays, marked not valid, and `pas-migrate status` names it.

CREATE FUNCTION pg_temp.keep_rule(tbl text, rule text, def text) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    EXECUTE format('ALTER TABLE %I DROP CONSTRAINT IF EXISTS %I', tbl, rule);
    EXECUTE format('ALTER TABLE %I ADD CONSTRAINT %I %s NOT VALID', tbl, rule, def);
    BEGIN
        EXECUTE format('ALTER TABLE %I VALIDATE CONSTRAINT %I', tbl, rule);
    EXCEPTION WHEN check_violation OR foreign_key_violation THEN
        RAISE WARNING 'rows in % do not keep the rule %: %', tbl, rule, SQLERRM;
    END;
END $$;

-- A named person.
SELECT pg_temp.keep_rule('follow_up_tasks', 'follow_up_tasks_check',
    $r$CHECK ((((outcome IS NULL) AND (closed_by IS NULL) AND (closed_at IS NULL)) OR ((outcome IS NOT NULL) AND (closed_at IS NOT NULL) AND (closed_by IS NOT NULL) AND (length(btrim(closed_by)) > 0))))$r$);
SELECT pg_temp.keep_rule('identity_proofings', 'identity_proofings_check',
    $r$CHECK ((((revoked_at IS NULL) AND (revoked_by IS NULL)) OR ((revoked_at IS NOT NULL) AND (revoked_by IS NOT NULL) AND (length(btrim(revoked_by)) > 0))))$r$);
SELECT pg_temp.keep_rule('interpreter_requests', 'interpreter_requests_check',
    $r$CHECK ((((status = 'confirmed') AND (confirmed_at IS NOT NULL) AND (confirmed_by IS NOT NULL) AND (length(btrim(confirmed_by)) > 0)) OR ((status = 'requested') AND (confirmed_at IS NULL) AND (confirmed_by IS NULL)) OR ((status = 'cancelled') AND (((confirmed_at IS NULL) AND (confirmed_by IS NULL)) OR ((confirmed_at IS NOT NULL) AND (confirmed_by IS NOT NULL) AND (length(btrim(confirmed_by)) > 0))))))$r$);
SELECT pg_temp.keep_rule('message_experiments', 'message_experiments_check',
    $r$CHECK ((((stopped_at IS NULL) AND (stopped_by IS NULL)) OR ((stopped_at IS NOT NULL) AND (stopped_by IS NOT NULL) AND (length(btrim(stopped_by)) > 0))))$r$);
SELECT pg_temp.keep_rule('patient_communication_profiles', 'patient_communication_profiles_needs_review_chk',
    $r$CHECK ((((needs_reviewed_at IS NULL) AND (needs_reviewed_by IS NULL)) OR ((needs_reviewed_at IS NOT NULL) AND (needs_reviewed_by IS NOT NULL) AND (length(btrim(needs_reviewed_by)) > 0))))$r$);
SELECT pg_temp.keep_rule('patient_communication_profiles', 'patient_communication_profiles_interpreter_chk',
    $r$CHECK ((((interpreter_kind IS NULL) AND (interpreter_language IS NULL)) OR ((interpreter_kind = 'spoken') AND ((interpreter_language IS NOT NULL) AND (length(btrim(interpreter_language)) >= 2) AND (length(btrim(interpreter_language)) <= 35))) OR ((interpreter_kind = ANY (ARRAY['bsl', 'deafblind'])) AND (interpreter_language IS NULL))))$r$);
SELECT pg_temp.keep_rule('pifu_episodes', 'pifu_episodes_check1',
    $r$CHECK ((status = 'closed') = (closed_at IS NOT NULL AND closed_by IS NOT NULL AND length(btrim(closed_by)) > 0))$r$);
SELECT pg_temp.keep_rule('print_batches', 'print_batches_check',
    $r$CHECK ((((sent_at IS NULL) AND (sent_by IS NULL)) OR ((sent_at IS NOT NULL) AND (sent_by IS NOT NULL) AND (length(btrim(sent_by)) > 0))))$r$);
SELECT pg_temp.keep_rule('still_needed_checks', 'still_needed_checks_check',
    $r$CHECK ((((answer IS NULL) AND (recorded_by IS NULL) AND (answered_at IS NULL)) OR ((answer IS NOT NULL) AND (answered_at IS NOT NULL) AND (recorded_by IS NOT NULL) AND (length(btrim(recorded_by)) > 0))))$r$);
SELECT pg_temp.keep_rule('support_flags', 'support_flags_check',
    $r$CHECK ((((resolved_at IS NULL) AND (resolved_by IS NULL) AND (outcome IS NULL)) OR ((resolved_at IS NOT NULL) AND (outcome IS NOT NULL) AND (resolved_by IS NOT NULL) AND (length(btrim(resolved_by)) > 0))))$r$);
SELECT pg_temp.keep_rule('validation_items', 'validation_items_check',
    $r$CHECK (((state <> ALL (ARRAY['kept', 'removed', 'reinstated'])) OR ((decided_by IS NOT NULL) AND (length(btrim(decided_by)) > 0) AND (decided_at IS NOT NULL))))$r$);
SELECT pg_temp.keep_rule('waitlist_entries', 'waitlist_entries_clinical_priority_chk',
    $r$CHECK ((((clinical_priority IS NULL) AND (clinical_priority_set_by IS NULL) AND (clinical_priority_review_by IS NULL)) OR ((clinical_priority = ANY (ARRAY['P1a', 'P1b', 'P2', 'P3', 'P4', 'P5', 'P6'])) AND (clinical_priority_set_by IS NOT NULL) AND (length(btrim(clinical_priority_set_by)) > 0) AND (clinical_priority_review_by IS NOT NULL))))$r$);
SELECT pg_temp.keep_rule('waitlist_entries', 'waitlist_entries_follow_up_target_chk',
    $r$CHECK ((((follow_up_target IS NULL) AND (follow_up_target_set_by IS NULL)) OR ((follow_up_target IS NOT NULL) AND (follow_up_target_set_by IS NOT NULL) AND (length(btrim(follow_up_target_set_by)) > 0))))$r$);

-- States and kinds. A missing value passes: whether a column may be empty is its own rule.
SELECT pg_temp.keep_rule('accounts', 'accounts_status_chk',
    $r$CHECK (status IN ('open', 'closed'))$r$);
SELECT pg_temp.keep_rule('appointment_series', 'appointment_series_status_chk',
    $r$CHECK (status IN ('active', 'cancelled'))$r$);
SELECT pg_temp.keep_rule('appointments', 'appointments_cancellation_reason_chk',
    $r$CHECK (cancellation_reason IN ('patient_request', 'provider_request', 'no_show', 'rescheduled', 'other'))$r$);
SELECT pg_temp.keep_rule('beds', 'beds_status_chk',
    $r$CHECK (status IN ('available', 'occupied', 'reserved', 'out_of_service', 'cleaning'))$r$);
SELECT pg_temp.keep_rule('consents', 'consents_consent_type_chk',
    $r$CHECK (consent_type IN ('data_processing', 'data_sharing', 'marketing', 'research', 'emergency_access'))$r$);
SELECT pg_temp.keep_rule('consents', 'consents_status_chk',
    $r$CHECK (status IN ('active', 'revoked', 'expired'))$r$);
SELECT pg_temp.keep_rule('coverages', 'coverages_kind_chk',
    $r$CHECK (kind IN ('insurance', 'self_pay', 'other'))$r$);
SELECT pg_temp.keep_rule('coverages', 'coverages_status_chk',
    $r$CHECK (status IN ('active', 'cancelled', 'draft', 'entered_in_error'))$r$);
SELECT pg_temp.keep_rule('encounters', 'encounters_class_chk',
    $r$CHECK (class IN ('outpatient', 'inpatient', 'emergency', 'day_case', 'home_care', 'virtual'))$r$);
SELECT pg_temp.keep_rule('encounters', 'encounters_status_chk',
    $r$CHECK (status IN ('planned', 'arrived', 'in_progress', 'on_leave', 'finished', 'cancelled'))$r$);
SELECT pg_temp.keep_rule('generated_letters', 'generated_letters_channel_chk',
    $r$CHECK (channel IN ('print', 'email', 'sms', 'apple_messages', 'whatsapp', 'portal'))$r$);
SELECT pg_temp.keep_rule('generated_letters', 'generated_letters_status_chk',
    $r$CHECK (status IN ('pending', 'sent', 'failed'))$r$);
SELECT pg_temp.keep_rule('inbound_replies', 'inbound_replies_modality_chk',
    $r$CHECK (modality IN ('in_person', 'video', 'phone'))$r$);
SELECT pg_temp.keep_rule('invoices', 'invoices_status_chk',
    $r$CHECK (status IN ('draft', 'finalized', 'paid', 'partially_paid', 'void'))$r$);
SELECT pg_temp.keep_rule('payments', 'payments_method_chk',
    $r$CHECK (method IN ('cash', 'card', 'bank_transfer', 'insurance', 'other'))$r$);
SELECT pg_temp.keep_rule('reminder_steps', 'reminder_steps_channel_chk',
    $r$CHECK (channel IN ('print', 'email', 'sms', 'apple_messages', 'whatsapp', 'portal'))$r$);
SELECT pg_temp.keep_rule('rtt_clock_events', 'rtt_clock_events_kind_chk',
    $r$CHECK (kind IN ('started', 'paused', 'resumed', 'stopped'))$r$);
SELECT pg_temp.keep_rule('rtt_pathways', 'rtt_pathways_status_chk',
    $r$CHECK (status IN ('active', 'paused', 'stopped'))$r$);
SELECT pg_temp.keep_rule('schedules', 'schedules_owner_kind_chk',
    $r$CHECK (owner_kind IN ('practitioner', 'bed', 'room', 'equipment'))$r$);
SELECT pg_temp.keep_rule('slots', 'slots_status_chk',
    $r$CHECK (status IN ('free', 'busy', 'blocked_out'))$r$);
SELECT pg_temp.keep_rule('upstream_inbox', 'upstream_inbox_source_chk',
    $r$CHECK (source IN ('person_service', 'worker_service', 'hl7_a40'))$r$);
SELECT pg_temp.keep_rule('validation_items', 'validation_items_asked_channel_chk',
    $r$CHECK (asked_channel IN ('phone', 'sms', 'whatsapp', 'email', 'in_person'))$r$);
SELECT pg_temp.keep_rule('waitlist_entries', 'waitlist_entries_priority_chk',
    $r$CHECK (priority IN ('routine', 'urgent', 'two_week_wait', 'emergency'))$r$);
SELECT pg_temp.keep_rule('waitlist_entries', 'waitlist_entries_status_chk',
    $r$CHECK (status IN ('waiting', 'booked', 'removed', 'treated'))$r$);

-- What a row belongs to.
SELECT pg_temp.keep_rule('wards', 'fk_wards_facility_id', 'FOREIGN KEY (facility_id) REFERENCES facilities (id)');
SELECT pg_temp.keep_rule('rooms', 'fk_rooms_ward_id', 'FOREIGN KEY (ward_id) REFERENCES wards (id)');
SELECT pg_temp.keep_rule('beds', 'fk_beds_room_id', 'FOREIGN KEY (room_id) REFERENCES rooms (id)');
SELECT pg_temp.keep_rule('slots', 'fk_slots_schedule_id', 'FOREIGN KEY (schedule_id) REFERENCES schedules (id)');
SELECT pg_temp.keep_rule('admissions', 'fk_admissions_encounter_id', 'FOREIGN KEY (encounter_id) REFERENCES encounters (id)');
SELECT pg_temp.keep_rule('admissions', 'fk_admissions_bed_id', 'FOREIGN KEY (bed_id) REFERENCES beds (id)');
SELECT pg_temp.keep_rule('bed_assignments', 'fk_bed_assignments_bed_id', 'FOREIGN KEY (bed_id) REFERENCES beds (id)');
SELECT pg_temp.keep_rule('bed_assignments', 'fk_bed_assignments_encounter_id', 'FOREIGN KEY (encounter_id) REFERENCES encounters (id)');
SELECT pg_temp.keep_rule('discharges', 'fk_discharges_admission_id', 'FOREIGN KEY (admission_id) REFERENCES admissions (id)');
SELECT pg_temp.keep_rule('transfers', 'fk_transfers_admission_id', 'FOREIGN KEY (admission_id) REFERENCES admissions (id)');
SELECT pg_temp.keep_rule('transfers', 'fk_transfers_from_bed_id', 'FOREIGN KEY (from_bed_id) REFERENCES beds (id)');
SELECT pg_temp.keep_rule('transfers', 'fk_transfers_to_bed_id', 'FOREIGN KEY (to_bed_id) REFERENCES beds (id)');
SELECT pg_temp.keep_rule('charges', 'fk_charges_account_id', 'FOREIGN KEY (account_id) REFERENCES accounts (id)');
SELECT pg_temp.keep_rule('invoices', 'fk_invoices_account_id', 'FOREIGN KEY (account_id) REFERENCES accounts (id)');
SELECT pg_temp.keep_rule('payments', 'fk_payments_invoice_id', 'FOREIGN KEY (invoice_id) REFERENCES invoices (id)');
SELECT pg_temp.keep_rule('rtt_clock_events', 'fk_rtt_clock_events_pathway_id', 'FOREIGN KEY (pathway_id) REFERENCES rtt_pathways (id)');

DROP FUNCTION pg_temp.keep_rule(text, text, text);
