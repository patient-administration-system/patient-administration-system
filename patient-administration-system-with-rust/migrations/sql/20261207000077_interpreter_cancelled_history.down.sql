ALTER TABLE interpreter_requests DROP CONSTRAINT interpreter_requests_check;
ALTER TABLE interpreter_requests ADD CONSTRAINT interpreter_requests_check CHECK (
    (status = 'confirmed') = (confirmed_at IS NOT NULL AND length(btrim(confirmed_by)) > 0)
);
