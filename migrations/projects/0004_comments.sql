CREATE TABLE projects_comment (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    task_id uuid NOT NULL REFERENCES projects_task,
    body text NOT NULL CHECK (body <> '')
);

CREATE INDEX projects_comment_task ON projects_comment (task_id, created_at);
