-- FND-233: when each clinic was live. A clinic put back to shadow was compared with a group that it was part of, and the
-- time after it went back counted as live.
CREATE TABLE IF NOT EXISTS noshow_live_periods (
  service_type text NOT NULL,
  began_at timestamptz NOT NULL,
  ended_at timestamptz,
  PRIMARY KEY (service_type, began_at),
  CHECK (ended_at IS NULL OR ended_at >= began_at)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_noshow_live_periods_open ON noshow_live_periods (service_type) WHERE ended_at IS NULL;
INSERT INTO noshow_live_periods (service_type, began_at, ended_at)
SELECT service_type, live_since, CASE WHEN stage = 'live' THEN NULL ELSE GREATEST(changed_at, live_since) END
FROM noshow_rollout WHERE live_since IS NOT NULL
ON CONFLICT DO NOTHING;

-- FND-234: how many bands the area bands are out of (PAS_DEPRIVATION_BANDS), so that a third of five is not counted with a
-- third of ten. Those held already are out of five, the default, when none is higher; otherwise it is not known, and they
-- count as unknown until they are read again.
ALTER TABLE person_demographics ADD COLUMN IF NOT EXISTS deprivation_scale smallint;
ALTER TABLE deprivation_lookup ADD COLUMN IF NOT EXISTS scale smallint;
UPDATE person_demographics SET deprivation_scale = 5
WHERE deprivation_quintile IS NOT NULL AND NOT EXISTS (SELECT 1 FROM person_demographics WHERE deprivation_quintile > 5)
  AND NOT EXISTS (SELECT 1 FROM deprivation_lookup WHERE quintile > 5);
UPDATE deprivation_lookup SET scale = 5 WHERE NOT EXISTS (SELECT 1 FROM deprivation_lookup WHERE quintile > 5);
