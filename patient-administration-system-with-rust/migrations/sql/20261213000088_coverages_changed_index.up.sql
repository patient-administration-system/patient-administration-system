-- TSC-6: `GET /fhir/Coverage?_lastUpdated=…` reads coverages by updated_at in a window, oldest first.

CREATE INDEX IF NOT EXISTS idx_coverages_updated ON coverages (updated_at, id);
