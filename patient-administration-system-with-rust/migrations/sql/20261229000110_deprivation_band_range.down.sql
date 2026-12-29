ALTER TABLE person_demographics DROP CONSTRAINT IF EXISTS person_demographics_deprivation_quintile_check;
ALTER TABLE person_demographics ADD CONSTRAINT person_demographics_deprivation_quintile_check
    CHECK (deprivation_quintile IS NULL OR deprivation_quintile BETWEEN 1 AND 5);
ALTER TABLE deprivation_lookup DROP CONSTRAINT IF EXISTS deprivation_lookup_quintile_check;
ALTER TABLE deprivation_lookup ADD CONSTRAINT deprivation_lookup_quintile_check
    CHECK (quintile BETWEEN 1 AND 5);
