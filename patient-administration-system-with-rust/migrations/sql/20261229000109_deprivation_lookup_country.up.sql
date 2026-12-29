-- QUAL-40 finding 9 (FR-145, FR-146, NFR-26): allow country-scoped postal codes in `deprivation_lookup` so
-- overlapping national postal systems do not collide. Unscoped rows use the empty string `''`.
ALTER TABLE deprivation_lookup
    ADD COLUMN IF NOT EXISTS country text NOT NULL DEFAULT ''
    CHECK (country = upper(country) AND country !~ '\s');
ALTER TABLE deprivation_lookup DROP CONSTRAINT IF EXISTS deprivation_lookup_pkey;
ALTER TABLE deprivation_lookup ADD CONSTRAINT deprivation_lookup_pkey PRIMARY KEY (country, postcode);
CREATE INDEX IF NOT EXISTS idx_deprivation_lookup_postcode ON deprivation_lookup (postcode);
