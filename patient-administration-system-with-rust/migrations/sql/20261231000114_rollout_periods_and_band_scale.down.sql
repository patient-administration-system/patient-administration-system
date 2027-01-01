ALTER TABLE deprivation_lookup DROP COLUMN IF EXISTS scale;
ALTER TABLE person_demographics DROP COLUMN IF EXISTS deprivation_scale;
DROP TABLE IF EXISTS noshow_live_periods;
