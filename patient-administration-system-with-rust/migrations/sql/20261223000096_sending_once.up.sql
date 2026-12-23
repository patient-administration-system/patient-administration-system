-- FND-20, NFR-19: whoever is about to message a patient about an appointment holds its claim, so that two runs at once send
-- one message. A claim nobody gave back (a crash) can be taken over when it has run out.

CREATE TABLE IF NOT EXISTS send_claims (
    name text PRIMARY KEY CHECK (length(btrim(name)) > 0),
    holder uuid NOT NULL,
    claimed_until timestamptz NOT NULL
);

-- FND-45: every reminder scan asks for the letters and the replies about an appointment; without these each question read
-- the whole table.

CREATE INDEX IF NOT EXISTS idx_generated_letters_appointment ON generated_letters (appointment_id, template_id) WHERE appointment_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_inbound_texts_appointment ON inbound_texts (appointment_id) WHERE appointment_id IS NOT NULL;
