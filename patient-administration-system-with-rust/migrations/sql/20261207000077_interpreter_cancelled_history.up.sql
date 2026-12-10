-- Allow cancelling an already-confirmed interpreter request while keeping its confirmation history
-- (confirmed_at, confirmed_by, booking_ref) for audit rather than clearing it.
ALTER TABLE interpreter_requests DROP CONSTRAINT interpreter_requests_check;
ALTER TABLE interpreter_requests ADD CONSTRAINT interpreter_requests_check CHECK (
    (status = 'confirmed' AND confirmed_at IS NOT NULL AND length(btrim(confirmed_by)) > 0)
    OR (status = 'requested' AND confirmed_at IS NULL AND confirmed_by IS NULL)
    OR (
        status = 'cancelled'
        AND (
            (confirmed_at IS NULL AND confirmed_by IS NULL)
            OR (confirmed_at IS NOT NULL AND length(btrim(confirmed_by)) > 0)
        )
    )
);
