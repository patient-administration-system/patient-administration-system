-- TSC-6: when a reasonable adjustment last changed, for `GET /fhir/Flag?_lastUpdated=…`. Recording one, ending one
-- and moving one to the surviving person at a merge each set it; an existing row takes its last recorded change.

ALTER TABLE reasonable_adjustments ADD COLUMN IF NOT EXISTS updated_at timestamptz;

UPDATE reasonable_adjustments SET updated_at = GREATEST(recorded_at, ended_at) WHERE updated_at IS NULL;

ALTER TABLE reasonable_adjustments ALTER COLUMN updated_at SET DEFAULT now(), ALTER COLUMN updated_at SET NOT NULL;

CREATE INDEX IF NOT EXISTS idx_reasonable_adjustments_updated ON reasonable_adjustments (updated_at, id);
