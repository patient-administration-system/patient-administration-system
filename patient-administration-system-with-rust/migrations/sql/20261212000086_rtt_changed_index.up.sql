-- TSC-6: `GET /api/rtt?updated_since=…` reads pathways by updated_at in a window, oldest first.

CREATE INDEX IF NOT EXISTS idx_rtt_pathways_updated ON rtt_pathways (updated_at, id);
