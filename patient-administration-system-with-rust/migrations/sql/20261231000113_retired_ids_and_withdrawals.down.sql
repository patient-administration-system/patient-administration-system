-- A consent that was taken back must not stand again.
DELETE FROM transport_consents WHERE withdrawn_at IS NOT NULL;
ALTER TABLE transport_consents DROP COLUMN IF EXISTS withdrawn_at;
DROP TABLE IF EXISTS person_retired_ids;
