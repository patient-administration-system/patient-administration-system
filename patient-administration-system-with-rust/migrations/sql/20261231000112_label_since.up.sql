-- FND-222 (CAP-12): the no-show fairness audit puts a past visit in the group its patient was in at the time. It went
-- by updated_at, which every refresh or edit of the row moves, so a visit lost its group although nothing about the
-- patient had changed. These columns say since when the row has had the bands, or the language, that it has.
ALTER TABLE person_demographics ADD COLUMN IF NOT EXISTS bands_since timestamptz;
UPDATE person_demographics SET bands_since = updated_at WHERE bands_since IS NULL;
ALTER TABLE person_demographics ALTER COLUMN bands_since SET DEFAULT now(), ALTER COLUMN bands_since SET NOT NULL;
ALTER TABLE patient_communication_profiles ADD COLUMN IF NOT EXISTS language_since timestamptz;
UPDATE patient_communication_profiles SET language_since = updated_at WHERE language_since IS NULL;
ALTER TABLE patient_communication_profiles ALTER COLUMN language_since SET DEFAULT now(), ALTER COLUMN language_since SET NOT NULL;
