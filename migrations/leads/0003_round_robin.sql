-- The last person a lead was handed to automatically, so the next one goes to the next person.
ALTER TABLE leads_pipeline ADD COLUMN last_assigned_to uuid REFERENCES person;
