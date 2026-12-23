-- FND-110, FR-239: when the transport provider was asked, which is when the patient's address left. A refused request has no
-- provider reference, so it was missing from the patient's list of disclosures.

ALTER TABLE transport_bookings ADD COLUMN asked_at timestamptz NULL;

UPDATE transport_bookings SET asked_at = created_at
 WHERE provider_ref IS NOT NULL OR last_error = 'the transport provider could not book the ride';

-- FND-34, NFR-14: the webhook address was kept whole in these texts, with any token in its path or query.

UPDATE outbox_events SET last_error = regexp_replace(last_error, '(https?://)([^/?# ]*@)?([^/?# ]+)[^ ]*', '\1\3', 'g')
 WHERE last_error LIKE '%http%';

UPDATE outbox_dead_letters SET last_error = regexp_replace(last_error, '(https?://)([^/?# ]*@)?([^/?# ]+)[^ ]*', '\1\3', 'g')
 WHERE last_error LIKE '%http%';
