-- A system request has no authenticated person. Preserve the FK for person actions.
ALTER TABLE audit_entry ADD COLUMN actor_kind text NOT NULL DEFAULT 'person',
    ALTER COLUMN actor DROP NOT NULL,
    ADD CONSTRAINT audit_actor_kind CHECK (
        (actor_kind='person' AND actor IS NOT NULL) OR
        (actor_kind='system' AND actor IS NULL)
    );

CREATE TABLE password_reset (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    person_id uuid NOT NULL UNIQUE REFERENCES person,
    code_digest bytea NOT NULL CHECK (octet_length(code_digest)=32),
    expires_at timestamptz NOT NULL,
    outbox_enc bytea,
    attempts smallint NOT NULL DEFAULT 0,
    lease uuid,
    next_attempt timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX reset_pending ON password_reset(next_attempt) WHERE outbox_enc IS NOT NULL;
