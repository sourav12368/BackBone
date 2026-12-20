CREATE TABLE my_work_duty (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    assignee_id uuid NOT NULL REFERENCES person,
    title text NOT NULL CHECK (title <> ''),
    cadence text NOT NULL CHECK (cadence IN ('daily','weekly','monthly')),
    -- 1 is Monday, 7 is Sunday
    weekday smallint CHECK (weekday BETWEEN 1 AND 7),
    -- a month shorter than this day runs on its last day
    month_day smallint CHECK (month_day BETWEEN 1 AND 31),
    starts_on date NOT NULL,
    ends_on date,
    CHECK (ends_on IS NULL OR ends_on >= starts_on),
    CHECK ((cadence = 'weekly') = (weekday IS NOT NULL)),
    CHECK ((cadence = 'monthly') = (month_day IS NOT NULL))
);

CREATE INDEX my_work_duty_assignee ON my_work_duty (assignee_id);
