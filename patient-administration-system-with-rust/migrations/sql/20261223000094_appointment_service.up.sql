-- FND-73, FR-71: the service of an appointment that has no slot to say it, so that a miss or a cancel on a service a
-- clinician has listed is never overlooked. A visit in a series takes it from the series; a booking by HL7 v2 from the
-- message. One made before this by HL7 v2 has none, and counts as not known.

ALTER TABLE appointments ADD COLUMN service_type text NULL;

UPDATE appointments a SET service_type = s.service_type
  FROM appointment_series s
 WHERE a.series_id = s.id AND a.slot_id IS NULL;
