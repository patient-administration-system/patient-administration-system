-- Undo FR-247's indexes.

DROP INDEX IF EXISTS idx_audit_log_user_ip;
DROP INDEX IF EXISTS idx_audit_log_user_id;
