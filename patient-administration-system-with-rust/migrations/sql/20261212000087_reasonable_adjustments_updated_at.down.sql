-- Undo when a reasonable adjustment last changed.

DROP INDEX IF EXISTS idx_reasonable_adjustments_updated;

ALTER TABLE reasonable_adjustments DROP COLUMN IF EXISTS updated_at;
