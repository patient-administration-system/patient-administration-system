-- An HL7 v2 message about an appointment tells it as it was when its event was queued (FND-142, FR-264), as one about a
-- visit does (FND-134). The copy is for the message only, and is dropped once the event is delivered.
ALTER TABLE outbox_events ADD COLUMN appointment_state jsonb;
ALTER TABLE outbox_dead_letters ADD COLUMN appointment_state jsonb;
