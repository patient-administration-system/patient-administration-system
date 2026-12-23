-- The calls are kept, under the nearest reason there was before; one open call for each appointment and reason.

UPDATE staff_call_tasks t SET reason = 'reschedule_request' WHERE reason = 'in_person_again'
  AND (handled_at IS NOT NULL OR NOT EXISTS (SELECT 1 FROM staff_call_tasks o
       WHERE o.appointment_id = t.appointment_id AND o.reason = 'reschedule_request' AND o.handled_at IS NULL));

DELETE FROM staff_call_tasks WHERE reason = 'in_person_again';

ALTER TABLE staff_call_tasks DROP CONSTRAINT IF EXISTS staff_call_tasks_reason_check;

ALTER TABLE staff_call_tasks ADD CONSTRAINT staff_call_tasks_reason_check CHECK (reason IN ('silent','reschedule_request','urgent_pathway','transport_failed','high_risk','video_failed','transport_unconfirmed'));
