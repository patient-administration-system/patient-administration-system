-- SEC-6, NFR-46: the audit log is append-only, and now the database says so. The documents called it append-only
-- and the application never changed a row, but nothing stopped a statement that did: a bug, a careless repair
-- or an injected query could rewrite or remove the record of who did what. A row may be inserted and read;
-- UPDATE, DELETE and TRUNCATE are refused, whoever asks through this connection.
--
-- What this does not do: a database owner can still drop the triggers. Evidence that an administrator did not
-- needs a copy of the log outside the database, which the PAS does not make.
-- A later migration that must rewrite audit rows (none has) drops and recreates the triggers in the open.

CREATE FUNCTION audit_log_is_append_only() RETURNS trigger
    LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit_log is append-only: % is refused (NFR-46)', TG_OP
        USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE TRIGGER audit_log_no_update_or_delete
    BEFORE UPDATE OR DELETE ON audit_log
    FOR EACH ROW EXECUTE FUNCTION audit_log_is_append_only();

CREATE TRIGGER audit_log_no_truncate
    BEFORE TRUNCATE ON audit_log
    FOR EACH STATEMENT EXECUTE FUNCTION audit_log_is_append_only();
