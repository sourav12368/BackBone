-- Invoice emails. A row is queued by `finance.invoice_send` and settled by the delivery job.
-- The address is kept because it is where the invoice was sent; it is never logged.
CREATE TABLE finance_invoice_email (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    invoice_id uuid NOT NULL REFERENCES finance_invoice,
    to_address text NOT NULL CHECK (to_address <> '' AND char_length(to_address) <= 254),
    status text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued','sent','failed')),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    sent_at timestamptz,
    error_code text,
    message_id text,
    CHECK ((status = 'sent') = (sent_at IS NOT NULL))
);
CREATE INDEX finance_invoice_email_invoice ON finance_invoice_email (invoice_id);
CREATE INDEX finance_invoice_email_queued ON finance_invoice_email (created_at) WHERE status = 'queued';
