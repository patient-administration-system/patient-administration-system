-- FND-79, FR-58, FR-214: one open call task for each appointment and reason, so that a request made after the last one was
-- closed makes a new task. Before this a second request was lost.

ALTER TABLE staff_call_tasks DROP CONSTRAINT IF EXISTS staff_call_tasks_appointment_id_reason_key;

CREATE UNIQUE INDEX IF NOT EXISTS ux_staff_call_tasks_open ON staff_call_tasks (appointment_id, reason) WHERE handled_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_staff_call_tasks_appointment ON staff_call_tasks (appointment_id, reason);

-- FND-78: when two records of one patient are merged and their communication profiles differ, what differed and when, so
-- that a person checks it with the patient. A review of the needs after that time settles it.

ALTER TABLE patient_communication_profiles ADD COLUMN merged_at timestamptz NULL, ADD COLUMN merge_differences text[] NOT NULL DEFAULT '{}';
