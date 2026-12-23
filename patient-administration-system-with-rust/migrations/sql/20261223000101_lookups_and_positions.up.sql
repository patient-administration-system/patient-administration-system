-- FND-63: the ids the server looks rows up by lead an index, so that a lookup does not read the whole table. The table
-- cannot be written to while its index is built.
-- FND-42: each subscription remembers how far its events were queued, and the outbox can be read from there.

CREATE INDEX IF NOT EXISTS ix_absence_blocked_slots_slot_id ON absence_blocked_slots (slot_id);
CREATE INDEX IF NOT EXISTS ix_accounts_person_id ON accounts (person_id);
CREATE INDEX IF NOT EXISTS ix_admissions_encounter_id ON admissions (encounter_id);
CREATE INDEX IF NOT EXISTS ix_bed_assignments_bed_id ON bed_assignments (bed_id);
CREATE INDEX IF NOT EXISTS ix_bed_assignments_encounter_id ON bed_assignments (encounter_id);
CREATE INDEX IF NOT EXISTS ix_bed_occupancy_events_person_id ON bed_occupancy_events (person_id);
CREATE INDEX IF NOT EXISTS ix_bed_reservations_person_id ON bed_reservations (person_id);
CREATE INDEX IF NOT EXISTS ix_charges_account_id ON charges (account_id);
CREATE INDEX IF NOT EXISTS ix_consents_person_id ON consents (person_id);
CREATE INDEX IF NOT EXISTS ix_discharges_admission_id ON discharges (admission_id);
CREATE INDEX IF NOT EXISTS ix_follow_up_tasks_person_id ON follow_up_tasks (person_id);
CREATE INDEX IF NOT EXISTS ix_inbound_replies_person_id ON inbound_replies (person_id);
CREATE INDEX IF NOT EXISTS ix_inbound_texts_person_id ON inbound_texts (person_id);
CREATE INDEX IF NOT EXISTS ix_interpreter_requests_person_id ON interpreter_requests (person_id);
CREATE INDEX IF NOT EXISTS ix_invoices_account_id ON invoices (account_id);
CREATE INDEX IF NOT EXISTS ix_message_experiment_assignments_appointment_id ON message_experiment_assignments (appointment_id);
CREATE INDEX IF NOT EXISTS ix_payments_invoice_id ON payments (invoice_id);
CREATE INDEX IF NOT EXISTS ix_pifu_episodes_person_id ON pifu_episodes (person_id);
CREATE INDEX IF NOT EXISTS ix_pifu_requests_episode_id ON pifu_requests (episode_id);
CREATE INDEX IF NOT EXISTS ix_pifu_requests_person_id ON pifu_requests (person_id);
CREATE INDEX IF NOT EXISTS ix_proxy_authorities_proxy_person_id ON proxy_authorities (proxy_person_id);
CREATE INDEX IF NOT EXISTS ix_rebook_offers_person_id ON rebook_offers (person_id);
CREATE INDEX IF NOT EXISTS ix_referrals_person_id ON referrals (person_id);
CREATE INDEX IF NOT EXISTS ix_reminder_steps_appointment_id ON reminder_steps (appointment_id);
CREATE INDEX IF NOT EXISTS ix_reply_tokens_person_id ON reply_tokens (person_id);
CREATE INDEX IF NOT EXISTS ix_rtt_pathways_person_id ON rtt_pathways (person_id);
CREATE INDEX IF NOT EXISTS ix_slot_offers_person_id ON slot_offers (person_id);
CREATE INDEX IF NOT EXISTS ix_slot_proposals_person_id ON slot_proposals (person_id);
CREATE INDEX IF NOT EXISTS ix_slot_releases_appointment_id ON slot_releases (appointment_id);
CREATE INDEX IF NOT EXISTS ix_slot_releases_slot_id ON slot_releases (slot_id);
CREATE INDEX IF NOT EXISTS ix_staff_call_tasks_person_id ON staff_call_tasks (person_id);
CREATE INDEX IF NOT EXISTS ix_standby_entries_person_id ON standby_entries (person_id);
CREATE INDEX IF NOT EXISTS ix_still_needed_checks_person_id ON still_needed_checks (person_id);
CREATE INDEX IF NOT EXISTS ix_transfers_admission_id ON transfers (admission_id);
CREATE INDEX IF NOT EXISTS ix_transport_bookings_appointment_id ON transport_bookings (appointment_id);
CREATE INDEX IF NOT EXISTS ix_transport_bookings_person_id ON transport_bookings (person_id);
CREATE INDEX IF NOT EXISTS ix_validation_items_person_id ON validation_items (person_id);
CREATE INDEX IF NOT EXISTS ix_waitlist_entries_person_id ON waitlist_entries (person_id);
CREATE INDEX IF NOT EXISTS ix_waitlist_entries_referral_id ON waitlist_entries (referral_id);
CREATE INDEX IF NOT EXISTS ix_work_items_person_id ON work_items (person_id);

-- The same index twice.
DROP INDEX IF EXISTS ux_coverages_active_policy;

ALTER TABLE subscriptions ADD COLUMN IF NOT EXISTS queued_to timestamptz NULL;
CREATE INDEX IF NOT EXISTS ix_outbox_events_at ON outbox_events (at, id);
