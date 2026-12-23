-- FND-11, FR-267: slots that were freed or made inside an absence before the PAS closed them itself. They are closed now,
-- and withdrawing the absence opens them. No table or column changes.

INSERT INTO absence_blocked_slots (absence_id, slot_id)
SELECT sa.id, s.id
  FROM slots s
  JOIN schedules h ON h.id = s.schedule_id
  JOIN staff_absences sa ON sa.owner_kind = h.owner_kind AND sa.owner_id = h.owner_id
 WHERE s.status = 'free' AND s.end_datetime > now() AND sa.withdrawn_at IS NULL
   AND sa.starts_at < s.end_datetime AND sa.ends_at > s.start_datetime
ON CONFLICT DO NOTHING;

UPDATE slots s SET status = 'blocked_out', updated_at = now()
 WHERE s.status = 'free' AND s.end_datetime > now()
   AND EXISTS (SELECT 1 FROM absence_blocked_slots b JOIN staff_absences sa ON sa.id = b.absence_id
                WHERE b.slot_id = s.id AND sa.withdrawn_at IS NULL
                  AND sa.starts_at < s.end_datetime AND sa.ends_at > s.start_datetime);
