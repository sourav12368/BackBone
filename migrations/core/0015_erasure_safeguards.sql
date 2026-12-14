-- Erasure safeguards. See decision 0025.
--
-- A person can only be erased with a second confirmation and a recorded reason.
-- A legal hold, or a retention rule that records a legal obligation, stops an
-- erasure until an administrator resolves it. Records below are append-only for
-- the application role: history of who held, erased and had to be told is never
-- rewritten.

ALTER TABLE retention_rule
    ADD COLUMN legal_obligation boolean NOT NULL DEFAULT false;

COMMENT ON COLUMN retention_rule.legal_obligation IS
    'The rule records a legal obligation to keep data, so erasing a person it may cover waits for an administrator decision.';

-- Every hold or release, with the reason. Current state is the newest row.
CREATE TABLE person_hold (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    person_id uuid NOT NULL REFERENCES person,
    held boolean NOT NULL,
    reason text NOT NULL
        CHECK (char_length(btrim(reason)) BETWEEN 3 AND 500)
);
CREATE INDEX person_hold_person ON person_hold (person_id, created_at DESC, id DESC);

COMMENT ON TABLE person_hold IS
    'Append-only record of legal holds and releases. The newest row is the current state.';

-- One row per erasure. It deliberately holds no email address and no personal
-- values beyond the human reason, which is needed to explain the decision.
CREATE TABLE person_erasure (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    person_id uuid NOT NULL REFERENCES person,
    actor uuid NOT NULL REFERENCES person,
    reason text NOT NULL
        CHECK (char_length(btrim(reason)) BETWEEN 3 AND 500)
);
CREATE INDEX person_erasure_person ON person_erasure (person_id, created_at);
CREATE INDEX person_erasure_actor ON person_erasure (actor, created_at);

COMMENT ON TABLE person_erasure IS
    'Append-only erasure decisions: who erased which person, when, and why. Replayed after a backup restore.';

-- Article 19: everyone downstream who must be told about the erasure.
CREATE TABLE person_erasure_notification (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    erasure_id uuid NOT NULL REFERENCES person_erasure,
    processor text NOT NULL
        CHECK (btrim(processor) <> '' AND char_length(btrim(processor)) <= 120),
    status text NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'notified', 'failed')),
    notified_at timestamptz,
    CHECK ((status = 'notified') = (notified_at IS NOT NULL)),
    UNIQUE (erasure_id, processor)
);
CREATE INDEX person_erasure_notification_pending
    ON person_erasure_notification (status, created_at)
    WHERE status <> 'notified';

COMMENT ON TABLE person_erasure_notification IS
    'Processors the erasure must be reported to (UK GDPR Article 19). Rows start pending; a later release records delivery.';
