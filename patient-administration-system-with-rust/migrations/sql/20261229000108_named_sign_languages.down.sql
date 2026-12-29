ALTER TABLE interpreter_cancellations DROP CONSTRAINT IF EXISTS interpreter_cancellations_language_chk;
ALTER TABLE interpreter_requests DROP CONSTRAINT IF EXISTS interpreter_requests_language_chk;

ALTER TABLE interpreter_cancellations DROP CONSTRAINT IF EXISTS interpreter_cancellations_kind_check;
ALTER TABLE interpreter_cancellations ADD CONSTRAINT interpreter_cancellations_kind_check
    CHECK (kind IN ('spoken', 'bsl', 'deafblind'));

ALTER TABLE interpreter_requests DROP CONSTRAINT IF EXISTS interpreter_requests_kind_check;
ALTER TABLE interpreter_requests ADD CONSTRAINT interpreter_requests_kind_check
    CHECK (kind IN ('spoken', 'bsl', 'deafblind'));

ALTER TABLE patient_communication_profiles DROP CONSTRAINT IF EXISTS patient_communication_profiles_interpreter_chk;
ALTER TABLE patient_communication_profiles ADD CONSTRAINT patient_communication_profiles_interpreter_chk
    CHECK ((((interpreter_kind IS NULL) AND (interpreter_language IS NULL)) OR ((interpreter_kind = 'spoken') AND ((interpreter_language IS NOT NULL) AND (length(btrim(interpreter_language)) >= 2) AND (length(btrim(interpreter_language)) <= 35))) OR ((interpreter_kind = ANY (ARRAY['bsl', 'deafblind'])) AND (interpreter_language IS NULL))));

ALTER TABLE patient_communication_profiles DROP CONSTRAINT IF EXISTS patient_communication_profiles_accessibility_needs_check;
ALTER TABLE patient_communication_profiles ADD CONSTRAINT patient_communication_profiles_accessibility_needs_check
    CHECK (accessibility_needs <@ ARRAY['easy_read','large_print','audio','british_sign_language','letter_only']);
