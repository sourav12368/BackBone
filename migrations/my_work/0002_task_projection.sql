-- Expand-only task projection for My Work (ADR 0031).
-- Keyed by (company_id, task_id) with positive monotonic revisions and either an
-- active assignment or a removal marker with no obsolete personal data.
-- Carries references only: no titles and no foreign keys to projects_* tables.
CREATE TABLE my_work_task_projection (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    company_id uuid NOT NULL REFERENCES company,
    task_id uuid NOT NULL CHECK (task_id <> '00000000-0000-0000-0000-000000000000'::uuid),
    revision bigint NOT NULL CHECK (revision >= 1),
    assignee_id uuid REFERENCES person,
    due_on date,
    removed_at timestamptz,
    UNIQUE (company_id, task_id),
    CHECK (
        assignee_id IS NULL
        OR assignee_id <> '00000000-0000-0000-0000-000000000000'::uuid
    ),
    CHECK (
        (removed_at IS NULL AND assignee_id IS NOT NULL)
        OR (removed_at IS NOT NULL AND assignee_id IS NULL AND due_on IS NULL)
    )
);

CREATE INDEX my_work_task_projection_active_assignee
    ON my_work_task_projection (company_id, assignee_id, due_on, task_id)
    WHERE removed_at IS NULL;
