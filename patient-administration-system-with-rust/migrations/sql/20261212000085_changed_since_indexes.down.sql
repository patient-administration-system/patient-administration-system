-- Undo the change-poll and audit-export indexes.

DROP INDEX IF EXISTS idx_audit_log_at;
DROP INDEX IF EXISTS idx_encounters_updated;
DROP INDEX IF EXISTS idx_waitlist_entries_updated;
DROP INDEX IF EXISTS idx_referrals_updated;
DROP INDEX IF EXISTS idx_appointments_updated;
