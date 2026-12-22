-- Signed intake sources: a web form or a lead-ads connection that may file records by
-- proving it holds a shared secret. The secret is sealed with the install's field key,
-- so a database dump alone cannot forge a submission.
CREATE TABLE intake_source (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    plugin text NOT NULL CHECK (plugin <> ''),
    kind text NOT NULL CHECK (kind IN ('web_form','meta_lead_ads','whatsapp')),
    name text NOT NULL CHECK (name <> ''),
    secret_sealed bytea NOT NULL,
    revoked_at timestamptz
);

CREATE UNIQUE INDEX intake_source_name ON intake_source (company_id, lower(name));

-- One row per delivery already handled, so a redelivery changes nothing.
CREATE TABLE intake_delivery (
    source_id uuid NOT NULL REFERENCES intake_source,
    delivery_id text NOT NULL CHECK (delivery_id <> '' AND length(delivery_id) <= 200),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (source_id, delivery_id)
);
