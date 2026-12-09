-- OEMR-13: a waiting-list entry past its follow-up target date with nothing booked becomes a work item in the
-- booking queue. The item asks a person to book it; it changes no order or offer (NFR-11).

ALTER TABLE work_items DROP CONSTRAINT IF EXISTS work_items_kind_check;

ALTER TABLE work_items ADD CONSTRAINT work_items_kind_check CHECK (kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome','follow_up_overdue'));

ALTER TABLE work_items DROP CONSTRAINT IF EXISTS work_items_subject_kind_check;

ALTER TABLE work_items ADD CONSTRAINT work_items_subject_kind_check CHECK (subject_kind IS NULL OR subject_kind IN ('appointment','pathway','profile','alert','waitlist_entry'));

ALTER TABLE work_views DROP CONSTRAINT IF EXISTS work_views_kind_check;

ALTER TABLE work_views ADD CONSTRAINT work_views_kind_check CHECK (kind IS NULL OR kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome','follow_up_overdue'));

-- The queue looks for these every minute.
CREATE INDEX IF NOT EXISTS idx_waitlist_waiting_follow_up ON waitlist_entries (follow_up_target) WHERE status = 'waiting' AND follow_up_target IS NOT NULL;
