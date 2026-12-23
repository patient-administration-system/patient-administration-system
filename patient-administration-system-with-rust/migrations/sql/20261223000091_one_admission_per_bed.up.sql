-- FND-3, FND-5, FR-262, FR-266: an encounter has at most one active bed, a bed at most one patient, and a bed that is
-- to close waits for its patient to leave.
--
-- Existing duplicates stop the migration and are listed: which admission is real is for the ward to say. Transfer or
-- discharge the wrong one, then run the migration again.

DO $$
DECLARE
    found text;
BEGIN
    SELECT string_agg(line, '; ') INTO found FROM (
        SELECT 'bed ' || bed_id || ' has ' || count(*) || ' patients (encounters '
               || string_agg(encounter_id::text, ', ' ORDER BY assigned_at) || ')' AS line
          FROM bed_assignments WHERE released_at IS NULL GROUP BY bed_id HAVING count(*) > 1
        UNION ALL
        SELECT 'encounter ' || encounter_id || ' has ' || count(*) || ' beds ('
               || string_agg(bed_id::text, ', ' ORDER BY assigned_at) || ')'
          FROM bed_assignments WHERE released_at IS NULL GROUP BY encounter_id HAVING count(*) > 1
    ) AS dup;
    IF found IS NOT NULL THEN
        RAISE EXCEPTION 'active bed assignments must be put right by the ward first: %', found;
    END IF;
END $$;

DROP INDEX IF EXISTS idx_bed_assignments_active;
CREATE UNIQUE INDEX ux_bed_assignments_active_bed ON bed_assignments (bed_id) WHERE released_at IS NULL;
CREATE UNIQUE INDEX ux_bed_assignments_active_encounter ON bed_assignments (encounter_id) WHERE released_at IS NULL;

ALTER TABLE beds ADD COLUMN closure_pending boolean NOT NULL DEFAULT false;
CREATE INDEX idx_beds_code ON beds (code);
