-- Undo OEMR-13. Items of the new kind are removed, and views of it widened to every kind, as the narrower checks
-- would refuse them.

DROP INDEX IF EXISTS idx_waitlist_waiting_follow_up;

DELETE FROM work_items WHERE kind = 'follow_up_overdue';

UPDATE work_views SET kind = NULL WHERE kind = 'follow_up_overdue';

ALTER TABLE work_views DROP CONSTRAINT IF EXISTS work_views_kind_check;

ALTER TABLE work_views ADD CONSTRAINT work_views_kind_check CHECK (kind IS NULL OR kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome'));

ALTER TABLE work_items DROP CONSTRAINT IF EXISTS work_items_subject_kind_check;

ALTER TABLE work_items ADD CONSTRAINT work_items_subject_kind_check CHECK (subject_kind IS NULL OR subject_kind IN ('appointment','pathway','profile','alert'));

ALTER TABLE work_items DROP CONSTRAINT IF EXISTS work_items_kind_check;

ALTER TABLE work_items ADD CONSTRAINT work_items_kind_check CHECK (kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome'));
