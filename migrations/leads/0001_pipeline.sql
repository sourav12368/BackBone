CREATE TABLE leads_pipeline (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    name text NOT NULL CHECK (name <> '')
);

CREATE UNIQUE INDEX leads_pipeline_name ON leads_pipeline (company_id, lower(name));

-- A stage the client names. `kind` says whether a lead in it is still being worked.
CREATE TABLE leads_stage (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    pipeline_id uuid NOT NULL REFERENCES leads_pipeline,
    name text NOT NULL CHECK (name <> ''),
    position integer NOT NULL CHECK (position >= 1),
    kind text NOT NULL DEFAULT 'open' CHECK (kind IN ('open','won','lost')),
    UNIQUE (pipeline_id, position) DEFERRABLE INITIALLY DEFERRED
);

CREATE UNIQUE INDEX leads_stage_name ON leads_stage (pipeline_id, lower(name));
