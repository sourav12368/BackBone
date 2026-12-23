-- Owner digests (decision 0046). A schedule says who gets a summary, how often, by which
-- channel and at what local time. A digest is one built summary of one period. The counts
-- are numbers by event kind only: no names, no numbers, no message text.
CREATE TABLE reports_digest_schedule (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    person_id uuid NOT NULL REFERENCES person,
    frequency text NOT NULL CHECK (frequency IN ('daily', 'weekly', 'monthly')),
    channel text NOT NULL CHECK (channel IN ('email', 'whatsapp')),
    send_at time NOT NULL,
    enabled boolean NOT NULL DEFAULT true,
    UNIQUE (person_id, frequency, channel)
);

CREATE INDEX reports_digest_schedule_company ON reports_digest_schedule (company_id);

CREATE TABLE reports_digest (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    schedule_id uuid NOT NULL REFERENCES reports_digest_schedule,
    period_start date NOT NULL,
    period_end date NOT NULL,
    counts jsonb NOT NULL,
    body text NOT NULL,
    status text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'sent', 'failed', 'skipped')),
    sent_at timestamptz,
    CHECK (period_end >= period_start),
    -- A period is built once, so a restarted scheduler never sends twice.
    UNIQUE (schedule_id, period_start)
);

CREATE INDEX reports_digest_queued ON reports_digest (created_at) WHERE status = 'queued';
