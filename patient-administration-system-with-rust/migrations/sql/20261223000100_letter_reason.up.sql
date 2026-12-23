-- FND-83: a patient whom nobody asked is sent the validation letter only with the reason why they could not be asked.

ALTER TABLE validation_items ADD COLUMN IF NOT EXISTS not_asked_reason text NULL CHECK (not_asked_reason IS NULL OR length(btrim(not_asked_reason)) BETWEEN 1 AND 500);
