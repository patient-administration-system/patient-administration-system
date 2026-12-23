-- FND-117: person-service merges two people before the PAS moves its own rows. Until it has, this says which two, so that
-- the same message sent again can finish the work: by then the retired number is found nowhere else.
CREATE TABLE person_merges_under_way (
    source_id UUID PRIMARY KEY,
    target_id UUID NOT NULL,
    -- Made from the retired number, its issuer and the person kept; the number itself is not held here.
    merge_key UUID NOT NULL,
    begun_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT person_merges_under_way_two_people_chk CHECK (source_id <> target_id)
);
