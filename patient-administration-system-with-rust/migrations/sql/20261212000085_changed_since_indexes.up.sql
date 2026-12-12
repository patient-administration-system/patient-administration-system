-- TSC-6 and FR-252: a system that polls for "what changed since" asks for rows by updated_at in a window, oldest
-- first (ties by id), and the daily audit export reads audit_log by `at` the same way. Without these each poll and
-- each export reads the whole table, which grows without end.

CREATE INDEX IF NOT EXISTS idx_appointments_updated ON appointments (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_referrals_updated ON referrals (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_waitlist_entries_updated ON waitlist_entries (updated_at, id);
CREATE INDEX IF NOT EXISTS idx_encounters_updated ON encounters (updated_at, id) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_audit_log_at ON audit_log (at, id);
