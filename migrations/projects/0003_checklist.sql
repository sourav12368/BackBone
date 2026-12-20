CREATE TABLE projects_checklist_item (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    task_id uuid NOT NULL REFERENCES projects_task,
    title text NOT NULL CHECK (title <> ''),
    done_at timestamptz,
    done_by uuid REFERENCES person,
    CHECK ((done_at IS NULL) = (done_by IS NULL))
);

CREATE INDEX projects_checklist_item_task ON projects_checklist_item (task_id);
