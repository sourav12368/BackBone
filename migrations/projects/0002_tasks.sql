CREATE TABLE projects_task (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    project_id uuid NOT NULL REFERENCES projects_project,
    assignee_id uuid NOT NULL REFERENCES person,
    title text NOT NULL CHECK (title <> ''),
    due_on date NOT NULL,
    status text NOT NULL DEFAULT 'todo' CHECK (status IN ('todo','doing','done'))
);

CREATE INDEX projects_task_project ON projects_task (project_id);
CREATE INDEX projects_task_assignee ON projects_task (assignee_id, due_on);
