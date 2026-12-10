-- FR-247: "what did this account do" and "what was done from this address" are asked of the audit log by actor
-- and time. Without these the query reads the whole table, which on a long-lived database is hundreds of
-- thousands of rows and grows without end.

CREATE INDEX IF NOT EXISTS idx_audit_log_user_id ON audit_log (user_id, at DESC) WHERE user_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_audit_log_user_ip ON audit_log (user_ip, at DESC) WHERE user_ip IS NOT NULL;
