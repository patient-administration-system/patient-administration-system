-- FND-109: an interpreter is booked by a person, outside the PAS. When the appointment is cancelled or moved, or the need
-- changes, that booking still stands until a person cancels it, so it is listed here until someone says they have.

CREATE TABLE IF NOT EXISTS interpreter_cancellations ( id uuid PRIMARY KEY, appointment_id uuid NOT NULL, person_id uuid NOT NULL, kind text NOT NULL CHECK (kind IN ('spoken','bsl','deafblind')), language text, booking_ref text, booked_by text NOT NULL, starts_at timestamptz NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), updated_at timestamptz NOT NULL DEFAULT now(), done_by text, done_at timestamptz, CHECK ((done_at IS NULL) = (done_by IS NULL)));

CREATE INDEX IF NOT EXISTS idx_interpreter_cancellations_open ON interpreter_cancellations (starts_at, id) WHERE done_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_interpreter_cancellations_person ON interpreter_cancellations (person_id);

-- Those cancelled before now, for a time still to come: nobody was told of them.
INSERT INTO interpreter_cancellations (id, appointment_id, person_id, kind, language, booking_ref, booked_by, starts_at)
  SELECT gen_random_uuid(), r.appointment_id, r.person_id, r.kind, r.language, r.booking_ref, r.confirmed_by, a.start_datetime
  FROM interpreter_requests r JOIN appointments a ON a.id = r.appointment_id
  WHERE r.status = 'cancelled' AND r.confirmed_at IS NOT NULL AND a.start_datetime > now();
