-- WPAS-24, FR-259: the id another system gave an appointment it sent (SIU^S12, SCH-1), with who issued that id, so
-- its later messages about the appointment find it. An id is only unique for its issuer.

CREATE TABLE appointment_placer_ids (
    issuer text NOT NULL CHECK (length(issuer) BETWEEN 1 AND 500),
    value text NOT NULL CHECK (length(value) BETWEEN 1 AND 200),
    appointment_id uuid NOT NULL REFERENCES appointments (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (issuer, value)
);
CREATE INDEX idx_appointment_placer_ids_appointment ON appointment_placer_ids (appointment_id);
