CREATE TABLE projects_project (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    owner_id uuid NOT NULL REFERENCES person,
    name text NOT NULL CHECK (name <> ''),
    starts_on date,
    ends_on date,
    CHECK (starts_on IS NULL OR ends_on IS NULL OR ends_on >= starts_on)
);

CREATE UNIQUE INDEX projects_project_name ON projects_project (company_id, lower(name));

CREATE TABLE projects_member (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    project_id uuid NOT NULL REFERENCES projects_project,
    person_id uuid NOT NULL REFERENCES person,
    UNIQUE (project_id, person_id)
);

CREATE INDEX projects_member_person ON projects_member (person_id);
