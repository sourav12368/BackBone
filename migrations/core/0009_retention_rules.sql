CREATE TABLE retention_rule (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    data_type text NOT NULL UNIQUE CHECK (data_type ~ '^[a-z][a-z0-9_]{0,63}$'),
    retention_days integer NOT NULL CHECK (retention_days BETWEEN 1 AND 36500),
    enabled boolean NOT NULL DEFAULT false
);
