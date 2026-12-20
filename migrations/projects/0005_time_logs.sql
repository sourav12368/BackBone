CREATE TABLE projects_time_log (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    task_id uuid NOT NULL REFERENCES projects_task,
    person_id uuid NOT NULL REFERENCES person,
    worked_on date NOT NULL,
    minutes integer NOT NULL CHECK (minutes BETWEEN 1 AND 1440)
);

CREATE INDEX projects_time_log_task ON projects_time_log (task_id);
CREATE INDEX projects_time_log_person ON projects_time_log (person_id, worked_on);
