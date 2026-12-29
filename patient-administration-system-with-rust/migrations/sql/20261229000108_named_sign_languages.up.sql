-- QUAL-40 finding 17 (FR-182, NFR-26): allow a named sign language (`sign` with a language code) and the
-- general `sign_language` accessibility need while keeping existing `bsl` and `british_sign_language` records valid.

CREATE OR REPLACE FUNCTION pg_temp.keep_rule(tbl text, rule text, def text) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    EXECUTE format('ALTER TABLE %I DROP CONSTRAINT IF EXISTS %I', tbl, rule);
    EXECUTE format('ALTER TABLE %I ADD CONSTRAINT %I %s NOT VALID', tbl, rule, def);
    BEGIN
        EXECUTE format('ALTER TABLE %I VALIDATE CONSTRAINT %I', tbl, rule);
    EXCEPTION WHEN check_violation OR foreign_key_violation THEN
        RAISE WARNING 'rows in % do not keep the rule %: %', tbl, rule, SQLERRM;
    END;
END $$;

SELECT pg_temp.keep_rule('patient_communication_profiles', 'patient_communication_profiles_accessibility_needs_check',
    $r$CHECK (accessibility_needs <@ ARRAY['easy_read','large_print','audio','sign_language','british_sign_language','letter_only'])$r$);

SELECT pg_temp.keep_rule('patient_communication_profiles', 'patient_communication_profiles_interpreter_chk',
    $r$CHECK ((((interpreter_kind IS NULL) AND (interpreter_language IS NULL)) OR ((interpreter_kind = ANY (ARRAY['spoken', 'sign'])) AND ((interpreter_language IS NOT NULL) AND (length(btrim(interpreter_language)) >= 2) AND (length(btrim(interpreter_language)) <= 35))) OR ((interpreter_kind = ANY (ARRAY['bsl', 'deafblind'])) AND (interpreter_language IS NULL))))$r$);

SELECT pg_temp.keep_rule('interpreter_requests', 'interpreter_requests_kind_check',
    $r$CHECK (kind IN ('spoken', 'sign', 'bsl', 'deafblind'))$r$);

SELECT pg_temp.keep_rule('interpreter_requests', 'interpreter_requests_language_chk',
    $r$CHECK ((((kind = ANY (ARRAY['spoken', 'sign'])) AND ((language IS NOT NULL) AND (length(btrim(language)) >= 2) AND (length(btrim(language)) <= 35))) OR ((kind = ANY (ARRAY['bsl', 'deafblind'])) AND (language IS NULL))))$r$);

SELECT pg_temp.keep_rule('interpreter_cancellations', 'interpreter_cancellations_kind_check',
    $r$CHECK (kind IN ('spoken', 'sign', 'bsl', 'deafblind'))$r$);

SELECT pg_temp.keep_rule('interpreter_cancellations', 'interpreter_cancellations_language_chk',
    $r$CHECK ((((kind = ANY (ARRAY['spoken', 'sign'])) AND ((language IS NOT NULL) AND (length(btrim(language)) >= 2) AND (length(btrim(language)) <= 35))) OR ((kind = ANY (ARRAY['bsl', 'deafblind'])) AND (language IS NULL))))$r$);

DROP FUNCTION pg_temp.keep_rule(text, text, text);
