-- FND-133: each stay in a bed belongs to one admission. A visit can have several: an inpatient made an outpatient and
-- admitted again keeps the visit.
-- FND-135: stays in beds and transfers have the order they were recorded in. Two of them can have one time.
-- FND-134: an event about a visit keeps what the visit was when it was queued, for the HL7 v2 message made from it.
--
-- Stop the server before this runs: the version before it writes stays that name no admission, which are now refused.

ALTER TABLE bed_assignments ADD COLUMN seq bigint;
UPDATE bed_assignments b SET seq = o.n FROM (
    -- Of two with one time, the one still active, or left later, was the later.
    SELECT id, row_number() OVER (ORDER BY assigned_at, released_at NULLS LAST, created_at, id) AS n FROM bed_assignments
) o WHERE o.id = b.id;
ALTER TABLE bed_assignments ALTER COLUMN seq SET NOT NULL;
ALTER TABLE bed_assignments ALTER COLUMN seq ADD GENERATED ALWAYS AS IDENTITY;
SELECT setval(pg_get_serial_sequence('bed_assignments', 'seq'), (SELECT coalesce(max(seq), 0) + 1 FROM bed_assignments), false);

ALTER TABLE transfers ADD COLUMN seq bigint;
UPDATE transfers t SET seq = o.n FROM (
    SELECT id, row_number() OVER (ORDER BY transferred_at, created_at, id) AS n FROM transfers
) o WHERE o.id = t.id;
ALTER TABLE transfers ALTER COLUMN seq SET NOT NULL;
ALTER TABLE transfers ALTER COLUMN seq ADD GENERATED ALWAYS AS IDENTITY;
SELECT setval(pg_get_serial_sequence('transfers', 'seq'), (SELECT coalesce(max(seq), 0) + 1 FROM transfers), false);

-- An admission began with the stay in its first bed that is nearest to it in time (the two were not written at quite the
-- same moment), and has every later one of its visit until the next admission began.
ALTER TABLE bed_assignments ADD COLUMN admission_id uuid;
WITH began AS (
    SELECT a.id, a.encounter_id, a.admitted_at, a.created_at,
           (SELECT b.seq FROM bed_assignments b WHERE b.encounter_id = a.encounter_id AND b.bed_id = a.bed_id
             ORDER BY abs(extract(epoch FROM b.assigned_at - a.admitted_at)), b.seq LIMIT 1) AS seq
      FROM admissions a
)
UPDATE bed_assignments b SET admission_id = (
    SELECT s.id FROM began s WHERE s.encounter_id = b.encounter_id
     ORDER BY (s.seq <= b.seq) DESC NULLS LAST, CASE WHEN s.seq <= b.seq THEN s.seq END DESC, s.admitted_at, s.created_at
     LIMIT 1
);
ALTER TABLE bed_assignments ADD CONSTRAINT fk_bed_assignments_admission_id FOREIGN KEY (admission_id) REFERENCES admissions (id);
CREATE INDEX ix_bed_assignments_admission_id ON bed_assignments (admission_id);

-- Rows that do not keep it do not stop the upgrade: the rule stays, marked not valid, and `pas-migrate status` names it.
ALTER TABLE bed_assignments ADD CONSTRAINT bed_assignments_admission_id_chk CHECK (admission_id IS NOT NULL) NOT VALID;
DO $$
BEGIN
    ALTER TABLE bed_assignments VALIDATE CONSTRAINT bed_assignments_admission_id_chk;
EXCEPTION WHEN check_violation THEN
    RAISE WARNING 'stays in beds on a visit with no admission do not keep the rule bed_assignments_admission_id_chk: %', SQLERRM;
END $$;

ALTER TABLE outbox_events ADD COLUMN encounter_state jsonb;
ALTER TABLE outbox_dead_letters ADD COLUMN encounter_state jsonb;
