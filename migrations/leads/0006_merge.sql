-- A merged lead stays as a row so its history is kept; `merged_into` points at the lead
-- that carries on. It is no longer worked, so it has no follow-up.
ALTER TABLE leads_lead DROP CONSTRAINT leads_lead_status_check;
ALTER TABLE leads_lead ADD CONSTRAINT leads_lead_status_check
    CHECK (status IN ('open','won','lost','merged'));
ALTER TABLE leads_lead ADD COLUMN merged_into uuid REFERENCES leads_lead;
ALTER TABLE leads_lead ADD CONSTRAINT leads_lead_merged_into_check
    CHECK ((status = 'merged') = (merged_into IS NOT NULL) AND merged_into IS DISTINCT FROM id);
