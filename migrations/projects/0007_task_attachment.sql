-- A file linked to a task (decisions 0034 and 0038). The bytes and their state live in core's
-- file_object; this row only says which task the file belongs to and what it is called.
-- Unlinking marks the row and never deletes it: removing a file is a retention decision.
CREATE TABLE projects_attachment (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    task_id uuid NOT NULL REFERENCES projects_task,
    file_id uuid NOT NULL UNIQUE REFERENCES file_object,
    name text NOT NULL CHECK (name <> '' AND char_length(name) <= 120),
    unlinked_at timestamptz,
    unlinked_by uuid REFERENCES person,
    CHECK ((unlinked_at IS NULL) = (unlinked_by IS NULL))
);

CREATE INDEX projects_attachment_task ON projects_attachment (task_id);
