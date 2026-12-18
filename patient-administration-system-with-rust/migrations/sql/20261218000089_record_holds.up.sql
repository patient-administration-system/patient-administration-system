-- OFH-3, FR-254: a hold that stops a patient's records being disposed of, and the recorded decision to keep or
-- dispose of them. Nothing here deletes anything, and no retention period is stated: those are the controller's.

CREATE TABLE record_holds (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL,
    reason text NOT NULL CHECK (length(btrim(reason)) BETWEEN 1 AND 500),
    placed_by text NOT NULL CHECK (length(btrim(placed_by)) > 0),
    placed_at timestamptz NOT NULL,
    released_by text CHECK (length(btrim(released_by)) > 0),
    released_at timestamptz,
    release_reason text CHECK (length(btrim(release_reason)) BETWEEN 1 AND 500),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT record_holds_released_whole CHECK (
        (released_at IS NULL) = (released_by IS NULL) AND (released_at IS NULL) = (release_reason IS NULL)
    )
);
CREATE INDEX idx_record_holds_person ON record_holds (person_id);
CREATE INDEX idx_record_holds_live ON record_holds (placed_at, id) WHERE released_at IS NULL;

CREATE TABLE retention_dispositions (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL,
    record_class text NOT NULL CONSTRAINT retention_dispositions_class_check CHECK (record_class IN ('record', 'billing', 'message')),
    decision text NOT NULL CONSTRAINT retention_dispositions_decision_check CHECK (decision IN ('keep', 'dispose')),
    cutoff date NOT NULL,
    reason text NOT NULL CHECK (length(btrim(reason)) BETWEEN 1 AND 500),
    decided_by text NOT NULL CHECK (length(btrim(decided_by)) > 0),
    decided_at timestamptz NOT NULL
);
CREATE INDEX idx_retention_dispositions_person ON retention_dispositions (person_id, decided_at DESC);

-- A decision is never edited or removed: a change of mind is a new row. The one change allowed is a merge of two
-- patient records moving the row, whole, to the surviving person.
CREATE FUNCTION retention_dispositions_are_append_only() RETURNS trigger
    LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND to_jsonb(NEW) - 'person_id' = to_jsonb(OLD) - 'person_id' THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'retention_dispositions is append-only: % is refused (FR-254)', TG_OP
        USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE TRIGGER retention_dispositions_no_update_or_delete
    BEFORE UPDATE OR DELETE ON retention_dispositions
    FOR EACH ROW EXECUTE FUNCTION retention_dispositions_are_append_only();

CREATE TRIGGER retention_dispositions_no_truncate
    BEFORE TRUNCATE ON retention_dispositions
    FOR EACH STATEMENT EXECUTE FUNCTION retention_dispositions_are_append_only();
