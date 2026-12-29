-- QUAL-40 finding 7 (FR-185, NFR-26): allow recording assessments from other five-level triage
-- acuity schemes (CTAS, ESI, ATS, SATS) alongside MTS. Recording only; no clinical logic (NEW-25).
ALTER TABLE triage_assessments DROP CONSTRAINT IF EXISTS triage_assessments_triage_system_check;
ALTER TABLE triage_assessments ADD CONSTRAINT triage_assessments_triage_system_check
    CHECK (triage_system = ANY (ARRAY['mts', 'ctas', 'esi', 'ats', 'sats']));
