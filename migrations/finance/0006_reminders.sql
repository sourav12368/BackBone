-- Payment reminders queued by rule steps (decision 0041). A reminder is an invoice email of
-- kind 'reminder'; this table keeps the one row per queued reminder that the limits count.
ALTER TABLE finance_invoice_email
    ADD COLUMN kind text NOT NULL DEFAULT 'invoice' CHECK (kind IN ('invoice','reminder'));

CREATE TABLE finance_reminder (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    invoice_id uuid NOT NULL REFERENCES finance_invoice,
    -- Made by the caller from its run and step, so a retry finds its own row.
    key uuid NOT NULL,
    email_id uuid NOT NULL REFERENCES finance_invoice_email,
    UNIQUE (invoice_id, key)
);
CREATE INDEX finance_reminder_invoice ON finance_reminder (invoice_id, created_at);
