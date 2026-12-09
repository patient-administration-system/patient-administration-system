-- Undo OEMR-4.

DROP INDEX IF EXISTS idx_appointments_unresolved_end;

DELETE FROM work_items WHERE kind = 'no_outcome';

UPDATE work_views SET kind = NULL WHERE kind = 'no_outcome';

ALTER TABLE work_views DROP CONSTRAINT IF EXISTS work_views_kind_check;

ALTER TABLE work_views ADD CONSTRAINT work_views_kind_check CHECK (kind IS NULL OR kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook'));

ALTER TABLE work_items DROP CONSTRAINT IF EXISTS work_items_kind_check;

ALTER TABLE work_items ADD CONSTRAINT work_items_kind_check CHECK (kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook'));
