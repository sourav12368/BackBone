-- What was said or done with a lead, newest last. Kept when leads are merged.
CREATE TABLE leads_contact (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    lead_id uuid NOT NULL REFERENCES leads_lead,
    kind text NOT NULL CHECK (kind IN ('call','message','meeting','note')),
    note text NOT NULL CHECK (note <> ''),
    happened_on date NOT NULL
);

CREATE INDEX leads_contact_lead ON leads_contact (lead_id, happened_on);
