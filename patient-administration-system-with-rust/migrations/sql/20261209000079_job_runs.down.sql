-- Undo OEMR-5.

ALTER TABLE job_leases
    DROP COLUMN IF EXISTS recorded_since,
    DROP COLUMN IF EXISTS failures,
    DROP COLUMN IF EXISTS runs,
    DROP COLUMN IF EXISTS last_success_at,
    DROP COLUMN IF EXISTS last_outcome,
    DROP COLUMN IF EXISTS last_finished_at,
    DROP COLUMN IF EXISTS every_seconds;
