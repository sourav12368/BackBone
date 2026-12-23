-- One shared queue for outgoing email (decision 0045, option A). A plugin queues a message
-- from inside its own action, so the thing it describes and the email commit together or not
-- at all. The recipient's address is read from `person.email` when the worker sends, never
-- copied here, so a changed or erased address is honoured. The payload is sealed with the
-- field key and bound to this table, column and row; the worker blanks it once the message is
-- sent or has failed for good. `last_error_code` holds a short code, never a message.
CREATE TABLE outbox_message (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    company_id uuid NOT NULL REFERENCES company,
    recipient_id uuid NOT NULL REFERENCES person,
    template text NOT NULL CHECK (template IN ('approval_link')),
    payload_enc bytea NOT NULL,
    state text NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'sending', 'sent', 'failed')),
    attempts smallint NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 3),
    lease uuid,
    lease_until timestamptz,
    next_attempt timestamptz NOT NULL DEFAULT now(),
    last_error_code text CHECK (last_error_code ~ '^[a-z_]{1,40}$'),
    sent_at timestamptz,
    CHECK ((state = 'sending') = (lease IS NOT NULL AND lease_until IS NOT NULL)),
    CHECK ((state = 'sent') = (sent_at IS NOT NULL))
);

CREATE INDEX outbox_message_due ON outbox_message (next_attempt) WHERE state = 'queued';
CREATE INDEX outbox_message_leased ON outbox_message (lease_until) WHERE state = 'sending';
CREATE INDEX outbox_message_finished ON outbox_message (updated_at) WHERE state IN ('sent', 'failed');
CREATE UNIQUE INDEX outbox_message_lease ON outbox_message (lease) WHERE lease IS NOT NULL;
