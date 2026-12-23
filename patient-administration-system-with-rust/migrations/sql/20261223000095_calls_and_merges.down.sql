ALTER TABLE patient_communication_profiles DROP COLUMN IF EXISTS merge_differences, DROP COLUMN IF EXISTS merged_at;

DROP INDEX IF EXISTS idx_staff_call_tasks_appointment;

DROP INDEX IF EXISTS ux_staff_call_tasks_open;

-- The rule before allowed one task in all, so only the newest of each is kept.
DELETE FROM staff_call_tasks t USING staff_call_tasks n
 WHERE n.appointment_id = t.appointment_id AND n.reason = t.reason AND (n.created_at, n.id) > (t.created_at, t.id);

ALTER TABLE staff_call_tasks ADD CONSTRAINT staff_call_tasks_appointment_id_reason_key UNIQUE (appointment_id, reason);
