-- OFH-9 and OEMR-7: export jobs, queued, built in the background, sealed at rest, and expiring. A job row stays as
-- the record of the export; its files are deleted when it expires or is cancelled.

CREATE TABLE IF NOT EXISTS export_jobs (
    id uuid PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('fhir_bulk')),
    requested_by text NOT NULL CHECK (length(btrim(requested_by)) > 0),
    request text NOT NULL,
    params jsonb NOT NULL,
    status text NOT NULL CHECK (status IN ('queued','running','done','failed','cancelled','expired')),
    progress bigint NOT NULL DEFAULT 0 CHECK (progress >= 0),
    requested_at timestamptz NOT NULL DEFAULT now(),
    transaction_time timestamptz NOT NULL,
    started_at timestamptz NULL,
    touched_at timestamptz NULL,
    finished_at timestamptz NULL,
    expires_at timestamptz NULL,
    CHECK (status <> 'done' OR expires_at IS NOT NULL)
);

CREATE INDEX IF NOT EXISTS idx_export_jobs_queue ON export_jobs (requested_at) WHERE status IN ('queued','running');

CREATE INDEX IF NOT EXISTS idx_export_jobs_expiry ON export_jobs (expires_at) WHERE status = 'done';

-- One sealed file: AES-256-GCM ciphertext with its tag, the nonce, and the SHA-256 of the plain content.
CREATE TABLE IF NOT EXISTS export_files (
    job_id uuid NOT NULL REFERENCES export_jobs (id) ON DELETE CASCADE,
    seq integer NOT NULL CHECK (seq > 0),
    resource_type text NOT NULL,
    count bigint NOT NULL CHECK (count > 0),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    nonce bytea NOT NULL CHECK (length(nonce) = 12),
    sealed bytea NOT NULL,
    PRIMARY KEY (job_id, seq)
);
