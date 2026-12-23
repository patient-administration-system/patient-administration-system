-- The log goes back to one row per step, so the steps of an earlier time are dropped.
DELETE FROM reminder_steps WHERE superseded_at IS NOT NULL;
DROP INDEX IF EXISTS ux_reminder_steps_current;
ALTER TABLE reminder_steps ADD CONSTRAINT reminder_steps_appointment_id_step_key UNIQUE (appointment_id, step);
ALTER TABLE reminder_steps DROP COLUMN superseded_at;

DROP INDEX IF EXISTS idx_appointments_moved;
ALTER TABLE appointments DROP COLUMN moved_at;
