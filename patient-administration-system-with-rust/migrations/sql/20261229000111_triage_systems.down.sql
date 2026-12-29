ALTER TABLE triage_assessments DROP CONSTRAINT IF EXISTS triage_assessments_triage_system_check;
ALTER TABLE triage_assessments ADD CONSTRAINT triage_assessments_triage_system_check
    CHECK (triage_system IN ('mts'));
