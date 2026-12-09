-- OEMR-5: when each background job last ran and how it ended, kept beside its lease so every replica reads the
-- same record. A run's error text is not kept: it goes to the log only, so it never reaches a client.

ALTER TABLE job_leases
    ADD COLUMN IF NOT EXISTS every_seconds integer NULL CHECK (every_seconds IS NULL OR every_seconds > 0),
    ADD COLUMN IF NOT EXISTS last_finished_at timestamptz NULL,
    ADD COLUMN IF NOT EXISTS last_outcome text NULL CHECK (last_outcome IS NULL OR last_outcome IN ('ran','failed','panicked')),
    ADD COLUMN IF NOT EXISTS last_success_at timestamptz NULL,
    ADD COLUMN IF NOT EXISTS runs bigint NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS failures bigint NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS recorded_since timestamptz NOT NULL DEFAULT now();
