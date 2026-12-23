DROP INDEX IF EXISTS idx_beds_code;
ALTER TABLE beds DROP COLUMN IF EXISTS closure_pending;
DROP INDEX IF EXISTS ux_bed_assignments_active_encounter;
DROP INDEX IF EXISTS ux_bed_assignments_active_bed;
CREATE INDEX IF NOT EXISTS idx_bed_assignments_active ON bed_assignments (bed_id) WHERE released_at IS NULL;
