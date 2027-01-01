-- FND-159, FND-177: a merge moves a person's rows to the record that is kept, but the audit log is never rewritten, so
-- what was done under the retired number is found only by it. This table says which numbers a person has had.
CREATE TABLE IF NOT EXISTS person_retired_ids (
  retired_id uuid PRIMARY KEY,
  person_id uuid NOT NULL,
  merged_at timestamptz NOT NULL DEFAULT now(),
  CHECK (retired_id <> person_id)
);
CREATE INDEX IF NOT EXISTS ix_person_retired_ids_person_id ON person_retired_ids (person_id);

-- The merges already done, from the audit log: the last one of each record, followed to the record kept in the end. One
-- that moved no rows left no audit row, and is not found.
WITH RECURSIVE last_merge AS (
  SELECT DISTINCT ON (entity_id) entity_id AS retired, (new_value->>'person_id')::uuid AS kept, at
  FROM audit_log WHERE action = 'upstream_person_merged' AND new_value->>'person_id' IS NOT NULL
  ORDER BY entity_id, at DESC, id
), followed AS (
  SELECT retired, kept, at, ARRAY[retired, kept] AS seen FROM last_merge WHERE retired <> kept
  UNION ALL
  SELECT f.retired, m.kept, f.at, f.seen || m.kept
  FROM followed f JOIN last_merge m ON m.retired = f.kept AND m.at >= f.at
  WHERE NOT m.kept = ANY (f.seen)
)
INSERT INTO person_retired_ids (retired_id, person_id, merged_at)
SELECT DISTINCT ON (retired) retired, kept, at FROM followed ORDER BY retired, cardinality(seen) DESC
ON CONFLICT (retired_id) DO NOTHING;

-- FND-157: withdrawing deleted the row, so a merge could not know of it, and brought back the older consent of the record
-- it retired.
ALTER TABLE transport_consents ADD COLUMN IF NOT EXISTS withdrawn_at timestamptz;
