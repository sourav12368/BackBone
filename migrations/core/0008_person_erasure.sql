ALTER TABLE person
    ADD COLUMN anonymized_at timestamptz,
    ADD CONSTRAINT person_anonymized_inactive
        CHECK (anonymized_at IS NULL OR status = 'inactive');
