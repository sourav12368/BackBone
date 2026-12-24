ALTER TABLE outbox_message DROP CONSTRAINT outbox_message_template_check;
ALTER TABLE outbox_message ADD CONSTRAINT outbox_message_template_check
    CHECK (template IN ('approval_link', 'rendered', 'staff_invitation'));

-- One current invitation per person. No code or email address is stored here.
CREATE TABLE staff_invitation (
    person_id uuid PRIMARY KEY REFERENCES person,
    message_id uuid NOT NULL UNIQUE REFERENCES outbox_message ON DELETE CASCADE,
    created_by uuid NOT NULL REFERENCES person,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT (clock_timestamp() + interval '24 hours'),
    proof bytea UNIQUE CHECK (octet_length(proof) = 32),
    seed_enc bytea,
    CHECK (seed_enc IS NULL OR proof IS NOT NULL)
);
CREATE INDEX staff_invitation_expiry ON staff_invitation(expires_at);
