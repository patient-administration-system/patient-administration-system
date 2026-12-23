-- FND-89: a phone or video visit moved to a clinic that only sees people in person puts the patient on the call list.

ALTER TABLE staff_call_tasks DROP CONSTRAINT IF EXISTS staff_call_tasks_reason_check;

ALTER TABLE staff_call_tasks ADD CONSTRAINT staff_call_tasks_reason_check CHECK (reason IN ('silent','reschedule_request','urgent_pathway','transport_failed','high_risk','video_failed','transport_unconfirmed','in_person_again'));
