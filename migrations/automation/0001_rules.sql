-- Automation rules, their run history and dead letters (decision 0042).
-- Rows hold selections, codes and references. No titles, names or message text.
CREATE TABLE automation_rule (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    -- The person the rule runs as: whoever saved it last. Their grants are read at run time.
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    name text NOT NULL CHECK (name <> '' AND char_length(name) <= 80),
    enabled boolean NOT NULL DEFAULT false,
    -- WHEN: exactly one of an event kind or a schedule interval.
    trigger_event text CHECK (trigger_event ~ '^[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$'),
    trigger_schedule text CHECK (trigger_schedule IN ('daily','weekly','monthly')),
    -- IF: a list of {field, op, value}. THEN: a list of catalogue steps.
    conditions jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(conditions) = 'array'),
    steps jsonb NOT NULL CHECK (jsonb_typeof(steps) = 'array' AND jsonb_array_length(steps) BETWEEN 1 AND 5),
    revision integer NOT NULL DEFAULT 1,
    CHECK ((trigger_event IS NULL) <> (trigger_schedule IS NULL))
);

CREATE INDEX automation_rule_trigger ON automation_rule (company_id, trigger_event) WHERE enabled;
CREATE INDEX automation_rule_schedule ON automation_rule (company_id, trigger_schedule) WHERE enabled;

CREATE TABLE automation_run (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    rule_id uuid NOT NULL REFERENCES automation_rule,
    -- An event id, or the interval a scheduled run belongs to (2026-12-22, 2026-W52, 2026-12).
    trigger_key text NOT NULL CHECK (trigger_key ~ '^[A-Za-z0-9:_.-]{1,64}$'),
    status text NOT NULL DEFAULT 'running' CHECK (status IN ('running','succeeded','failed')),
    -- One entry per step: {action, outcome}. Never values.
    outcome jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(outcome) = 'array'),
    error_code text CHECK (error_code ~ '^[a-z0-9_.:-]{1,64}$'),
    failed_step smallint,
    -- A rule runs once per trigger, however often the trigger is delivered.
    UNIQUE (rule_id, trigger_key)
);

CREATE INDEX automation_run_recent ON automation_run (company_id, created_at DESC);

CREATE TABLE automation_dead_letter (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    run_id uuid NOT NULL UNIQUE REFERENCES automation_run,
    rule_id uuid NOT NULL REFERENCES automation_rule,
    error_code text NOT NULL CHECK (error_code ~ '^[a-z0-9_.:-]{1,64}$'),
    dismissed_at timestamptz,
    dismissed_by uuid REFERENCES person
);

CREATE INDEX automation_dead_letter_open ON automation_dead_letter (company_id, created_at DESC)
    WHERE dismissed_at IS NULL;
