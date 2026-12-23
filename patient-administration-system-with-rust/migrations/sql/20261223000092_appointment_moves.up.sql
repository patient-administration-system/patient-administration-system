-- FND-7, FR-265: an appointment moved in place (SIU^S13) starts a new round of reminders. What was sent for the old
-- time is kept, marked as superseded, and no longer counts.

ALTER TABLE appointments ADD COLUMN moved_at timestamptz NULL;
CREATE INDEX idx_appointments_moved ON appointments (moved_at) WHERE moved_at IS NOT NULL;

ALTER TABLE reminder_steps ADD COLUMN superseded_at timestamptz NULL;
ALTER TABLE reminder_steps DROP CONSTRAINT reminder_steps_appointment_id_step_key;
CREATE UNIQUE INDEX ux_reminder_steps_current ON reminder_steps (appointment_id, step) WHERE superseded_at IS NULL;
