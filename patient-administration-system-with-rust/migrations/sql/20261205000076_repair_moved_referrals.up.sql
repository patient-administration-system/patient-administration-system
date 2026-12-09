-- AUD-2a: appointments moved before a move carried the referral lost it, so a patient's cancel could skip the
-- staff call an open suspicion requires (FR-214). The link is given back only where the database recorded which
-- appointment replaced which, for the same patient: a chosen rebooking offer, or an applied rebooking reply.
-- A move may have followed a move, so the link is carried down the chain. A proxy's move recorded no such link
-- and nothing is guessed: each moved appointment whose replacement cannot be told is recorded for a person to
-- check. Both outcomes are audit rows (`referral_restored`, `referral_not_restored`), so they can be counted.

WITH RECURSIVE moves (old_id, new_id) AS (
    SELECT entity_id, (new_value ->> 'new_appointment_id')::uuid FROM audit_log
     WHERE entity_type = 'appointment' AND action = 'rebook_offer_chosen' AND new_value ->> 'new_appointment_id' IS NOT NULL
    UNION
    SELECT appointment_id, new_appointment_id FROM inbound_replies
     WHERE action = 'rebook' AND status = 'applied' AND new_appointment_id IS NOT NULL
), chain (id, referral_id, moved_from) AS (
    SELECT n.id, o.referral_id, o.id
      FROM moves m
      JOIN appointments o ON o.id = m.old_id
      JOIN appointments n ON n.id = m.new_id AND n.person_id = o.person_id
     WHERE o.referral_id IS NOT NULL AND n.referral_id IS NULL
    UNION
    SELECT n.id, c.referral_id, o.id
      FROM chain c
      JOIN moves m ON m.old_id = c.id
      JOIN appointments o ON o.id = m.old_id
      JOIN appointments n ON n.id = m.new_id AND n.person_id = o.person_id
     WHERE n.referral_id IS NULL
), filled AS (
    UPDATE appointments a SET referral_id = c.referral_id, updated_at = now()
      FROM chain c
     WHERE a.id = c.id AND a.referral_id IS NULL
    RETURNING a.id, a.referral_id, c.moved_from
)
INSERT INTO audit_log (id, entity_type, entity_id, action, new_value, user_id, reason_code, context)
SELECT gen_random_uuid(), 'appointment', id, 'referral_restored', jsonb_build_object('referral_id', referral_id),
       'migration', 'rescheduled', jsonb_build_object('moved_from', moved_from)
  FROM filled;

-- A moved appointment is accounted for when a later appointment of the same patient carries its referral.
INSERT INTO audit_log (id, entity_type, entity_id, action, user_id, reason_code, context)
SELECT gen_random_uuid(), 'appointment', p.id, 'referral_not_restored', 'migration', 'rescheduled',
       jsonb_build_object('referral_id', p.referral_id)
  FROM appointments p
 WHERE p.status = 'cancelled' AND p.cancellation_reason = 'rescheduled' AND p.referral_id IS NOT NULL
   AND NOT EXISTS (SELECT 1 FROM appointments n
                    WHERE n.person_id = p.person_id AND n.referral_id = p.referral_id AND n.created_at > p.created_at)
   AND NOT EXISTS (SELECT 1 FROM audit_log l
                    WHERE l.entity_type = 'appointment' AND l.entity_id = p.id AND l.action = 'referral_not_restored');
