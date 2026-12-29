DROP INDEX IF EXISTS idx_deprivation_lookup_postcode;
ALTER TABLE deprivation_lookup DROP CONSTRAINT IF EXISTS deprivation_lookup_pkey;
ALTER TABLE deprivation_lookup DROP COLUMN IF EXISTS country;
ALTER TABLE deprivation_lookup ADD CONSTRAINT deprivation_lookup_pkey PRIMARY KEY (postcode);
