CREATE TABLE leads_source (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    name text NOT NULL CHECK (name <> '')
);

CREATE UNIQUE INDEX leads_source_name ON leads_source (company_id, lower(name));

-- `email_norm` and `phone_norm` are the lower-cased address and the digits of the number,
-- kept beside the typed values so duplicates can be found with an index.
CREATE TABLE leads_lead (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    pipeline_id uuid NOT NULL REFERENCES leads_pipeline,
    stage_id uuid NOT NULL REFERENCES leads_stage,
    source_id uuid REFERENCES leads_source,
    owner_id uuid NOT NULL REFERENCES person,
    name text NOT NULL CHECK (name <> ''),
    email text,
    phone text,
    email_norm text,
    phone_norm text,
    status text NOT NULL DEFAULT 'open' CHECK (status IN ('open','won','lost')),
    next_follow_up_on date,
    CHECK (email_norm IS NOT NULL OR phone_norm IS NOT NULL),
    -- A lead being worked always has a next follow-up; a closed one has none.
    CHECK ((status = 'open') = (next_follow_up_on IS NOT NULL))
);

CREATE INDEX leads_lead_owner ON leads_lead (owner_id, next_follow_up_on);
CREATE INDEX leads_lead_stage ON leads_lead (stage_id);
CREATE INDEX leads_lead_email ON leads_lead (company_id, email_norm) WHERE email_norm IS NOT NULL;
CREATE INDEX leads_lead_phone ON leads_lead (company_id, phone_norm) WHERE phone_norm IS NOT NULL;
