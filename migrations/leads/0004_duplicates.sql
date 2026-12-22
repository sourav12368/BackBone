-- A lead that shares a normalised email address or phone number with an earlier one.
-- Only flagged here; a person decides whether to merge them.
CREATE TABLE leads_duplicate (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    lead_id uuid NOT NULL REFERENCES leads_lead,
    other_id uuid NOT NULL REFERENCES leads_lead,
    matched_on text NOT NULL CHECK (matched_on IN ('email','phone')),
    CHECK (lead_id <> other_id),
    UNIQUE (lead_id, other_id, matched_on)
);

CREATE INDEX leads_duplicate_other ON leads_duplicate (other_id);
