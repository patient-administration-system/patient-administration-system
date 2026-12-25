ALTER TABLE outbox_dead_letters DROP COLUMN IF EXISTS encounter_state;
ALTER TABLE outbox_events DROP COLUMN IF EXISTS encounter_state;
ALTER TABLE bed_assignments DROP CONSTRAINT IF EXISTS bed_assignments_admission_id_chk;
DROP INDEX IF EXISTS ix_bed_assignments_admission_id;
ALTER TABLE bed_assignments DROP COLUMN IF EXISTS admission_id;
ALTER TABLE transfers DROP COLUMN IF EXISTS seq;
ALTER TABLE bed_assignments DROP COLUMN IF EXISTS seq;
