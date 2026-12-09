-- OEMR-4: an appointment that ended still booked or arrived, with no outcome recorded, becomes a work item in the
-- booking queue. The item asks a person to record what happened; it closes when they do.

ALTER TABLE work_items DROP CONSTRAINT IF EXISTS work_items_kind_check;

ALTER TABLE work_items ADD CONSTRAINT work_items_kind_check CHECK (kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome'));

ALTER TABLE work_views DROP CONSTRAINT IF EXISTS work_views_kind_check;

ALTER TABLE work_views ADD CONSTRAINT work_views_kind_check CHECK (kind IS NULL OR kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome'));

-- The queue looks for these every minute.
CREATE INDEX IF NOT EXISTS idx_appointments_unresolved_end ON appointments (end_datetime) WHERE status IN ('booked','arrived') AND deleted_at IS NULL;
