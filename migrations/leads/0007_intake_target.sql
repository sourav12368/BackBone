-- Where leads arriving through a connected intake source are filed.
CREATE TABLE leads_intake_target (
    intake_source_id uuid PRIMARY KEY REFERENCES intake_source,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    pipeline_id uuid NOT NULL REFERENCES leads_pipeline,
    lead_source_id uuid REFERENCES leads_source
);
