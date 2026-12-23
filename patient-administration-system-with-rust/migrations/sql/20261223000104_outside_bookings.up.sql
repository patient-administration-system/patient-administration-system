-- WPAS-27: a visit booked by another system keeps the place and the clinician it named, as text, and one that falls at
-- the same time as another visit is kept and becomes a work item.
ALTER TABLE appointments ADD COLUMN IF NOT EXISTS place text CONSTRAINT appointments_place_chk CHECK (length(btrim(place)) BETWEEN 1 AND 250);

ALTER TABLE appointments ADD COLUMN IF NOT EXISTS clinician_name text CONSTRAINT appointments_clinician_name_chk CHECK (length(btrim(clinician_name)) BETWEEN 1 AND 250);

ALTER TABLE work_items DROP CONSTRAINT IF EXISTS work_items_kind_check;

ALTER TABLE work_items ADD CONSTRAINT work_items_kind_check CHECK (kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome','follow_up_overdue','overlapping_visits'));

ALTER TABLE work_views DROP CONSTRAINT IF EXISTS work_views_kind_check;

ALTER TABLE work_views ADD CONSTRAINT work_views_kind_check CHECK (kind IS NULL OR kind IN ('call','follow_up','validation','needs_review','tolerance_alert','unreached','absence_rebook','no_outcome','follow_up_overdue','overlapping_visits'));
