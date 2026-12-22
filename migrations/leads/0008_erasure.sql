-- Erasing a lead's personal data (a data-subject request). The row stays so history, counts
-- and links keep working; the name, email, phone and contact notes are overwritten and the
-- time is recorded. Expand-only: `erased_at` is new, and the rule that a lead keeps an email
-- or phone is relaxed for erased leads.
ALTER TABLE leads_lead ADD COLUMN erased_at timestamptz;
ALTER TABLE leads_lead DROP CONSTRAINT leads_lead_check;
ALTER TABLE leads_lead ADD CONSTRAINT leads_lead_contact_check
    CHECK (email_norm IS NOT NULL OR phone_norm IS NOT NULL OR erased_at IS NOT NULL);
-- An erased lead holds no contact details at all.
ALTER TABLE leads_lead ADD CONSTRAINT leads_lead_erased_check
    CHECK (erased_at IS NULL OR (email IS NULL AND phone IS NULL AND email_norm IS NULL AND phone_norm IS NULL));

ALTER TABLE leads_contact ADD COLUMN erased_at timestamptz;
