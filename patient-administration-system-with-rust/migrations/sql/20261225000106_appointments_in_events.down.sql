ALTER TABLE outbox_dead_letters DROP COLUMN IF EXISTS appointment_state;
ALTER TABLE outbox_events DROP COLUMN IF EXISTS appointment_state;
