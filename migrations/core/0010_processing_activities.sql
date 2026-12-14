CREATE TABLE processing_activity (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    data_type text NOT NULL CHECK (data_type ~ '^[a-z][a-z0-9_]{0,63}$'),
    name text NOT NULL CHECK (name <> ''),
    purpose text NOT NULL CHECK (purpose <> ''),
    lawful_basis text NOT NULL CHECK (
        lawful_basis IN (
            'consent',
            'contract',
            'legal_obligation',
            'vital_interests',
            'public_task',
            'legitimate_interests'
        )
    ),
    data_subject_categories text[] NOT NULL CHECK (
        cardinality(data_subject_categories) BETWEEN 1 AND 20
    ),
    personal_data_categories text[] NOT NULL CHECK (
        cardinality(personal_data_categories) BETWEEN 1 AND 20
    ),
    recipient_categories text[] NOT NULL CHECK (
        cardinality(recipient_categories) BETWEEN 1 AND 20
    ),
    transfer_details text,
    transfer_safeguards text,
    retention_data_type text REFERENCES retention_rule(data_type),
    retention_criteria text NOT NULL CHECK (retention_criteria <> ''),
    security_measures text NOT NULL CHECK (security_measures <> ''),
    enabled boolean NOT NULL DEFAULT true,
    UNIQUE (company_id, data_type),
    CHECK ((transfer_details IS NULL) = (transfer_safeguards IS NULL))
);

CREATE INDEX processing_activity_company ON processing_activity (company_id, data_type);
