-- QUAL-40 finding 9 (FR-145, FR-146, NFR-26): allow configurable deprivation band counts (2 to 20,
-- configured via `PAS_DEPRIVATION_BANDS`, default 5) instead of fixed quintiles (1 to 5).
-- The application enforces the active upper bound `1..=PAS_DEPRIVATION_BANDS`; the database enforces
-- the maximum supported range `1..=20`.
ALTER TABLE deprivation_lookup DROP CONSTRAINT IF EXISTS deprivation_lookup_quintile_check;
ALTER TABLE deprivation_lookup ADD CONSTRAINT deprivation_lookup_quintile_check
    CHECK (quintile BETWEEN 1 AND 20);
ALTER TABLE person_demographics DROP CONSTRAINT IF EXISTS person_demographics_deprivation_quintile_check;
ALTER TABLE person_demographics ADD CONSTRAINT person_demographics_deprivation_quintile_check
    CHECK (deprivation_quintile IS NULL OR deprivation_quintile BETWEEN 1 AND 20);
