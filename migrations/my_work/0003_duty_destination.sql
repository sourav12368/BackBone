-- Duty destination and occurrence record (decision 0036). Expand-only: existing duties keep
-- working and stay unscheduled, because a duty without a project is never scheduled.
ALTER TABLE my_work_duty
    ADD COLUMN project_id uuid CHECK (project_id <> '00000000-0000-0000-0000-000000000000'::uuid),
    ADD COLUMN revision integer NOT NULL DEFAULT 1 CHECK (revision >= 1);

-- One row per scheduled occurrence. The project is reached only by id: no foreign key to a
-- Projects table, because plugins depend only on core. Rows are never rewritten or deleted,
-- so a past occurrence stays as it was whatever happens to the duty later.
CREATE TABLE my_work_occurrence (
    duty_id uuid NOT NULL REFERENCES my_work_duty (id),
    local_date date NOT NULL,
    duty_revision integer NOT NULL CHECK (duty_revision >= 1),
    task_id uuid NOT NULL CHECK (task_id <> '00000000-0000-0000-0000-000000000000'::uuid),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (duty_id, local_date)
);
