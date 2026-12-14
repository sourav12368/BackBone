CREATE TABLE consent (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    person_id uuid REFERENCES person,
    purpose text NOT NULL CHECK (purpose ~ '^[a-z][a-z0-9_]{0,63}$'),
    source text NOT NULL CHECK (source ~ '^[a-z][a-z0-9_-]{0,63}$'),
    given_at timestamptz NOT NULL DEFAULT now(),
    withdrawn_at timestamptz,
    anonymized_at timestamptz,
    CHECK ((person_id IS NULL) = (anonymized_at IS NOT NULL)),
    CHECK (withdrawn_at IS NULL OR withdrawn_at >= given_at)
);

CREATE UNIQUE INDEX consent_active_person_purpose
    ON consent (person_id, purpose)
    WHERE person_id IS NOT NULL AND withdrawn_at IS NULL;
CREATE INDEX consent_person ON consent (person_id) WHERE person_id IS NOT NULL;
