-- Undo WPAS-27. The places and clinicians kept are lost; items of the new kind are removed, and views of it widened to
-- every kind, as the narrower checks would refuse them.
DELETE FROM work_items WHERE kind = 'overlapping_visits';

UPDATE work_views SET kind = NULL WHERE kind = 'overlapping_visits';

ALTER TABLE work_items DROP CONSTRAINT IF EXISTS work_items_kind_check;

ALTER TABLE work_items ADD CONSTRAINT work_items_kind_check CHECK (kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome','follow_up_overdue'));

ALTER TABLE work_views DROP CONSTRAINT IF EXISTS work_views_kind_check;

ALTER TABLE work_views ADD CONSTRAINT work_views_kind_check CHECK (kind IS NULL OR kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome','follow_up_overdue'));

ALTER TABLE appointments DROP COLUMN IF EXISTS clinician_name;

ALTER TABLE appointments DROP COLUMN IF EXISTS place;
