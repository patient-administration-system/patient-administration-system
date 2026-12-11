-- FR-248: one switch that stops every outgoing message to patients, for an incident (a wrong template, a
-- wrong list, a compromised carrier account). A row here means "paused"; no row means "sending". At most one
-- row can exist. Who paused, when and why are on the row; the audit log keeps the history.

CREATE TABLE IF NOT EXISTS messaging_pause (
    only_one boolean PRIMARY KEY DEFAULT true CHECK (only_one),
    paused_at timestamptz NOT NULL DEFAULT now(),
    paused_by text NOT NULL CHECK (length(btrim(paused_by)) > 0),
    reason text NOT NULL CHECK (length(btrim(reason)) BETWEEN 1 AND 500)
);
