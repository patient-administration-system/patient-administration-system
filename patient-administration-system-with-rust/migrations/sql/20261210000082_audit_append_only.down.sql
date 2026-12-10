-- Undo SEC-6: audit rows can be changed and removed again.

DROP TRIGGER IF EXISTS audit_log_no_truncate ON audit_log;
DROP TRIGGER IF EXISTS audit_log_no_update_or_delete ON audit_log;
DROP FUNCTION IF EXISTS audit_log_is_append_only();
