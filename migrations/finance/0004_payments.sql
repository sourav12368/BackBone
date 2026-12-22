-- Remembers which invoices have already been reported overdue, so the overdue event
-- goes out once per invoice however often the check runs.
CREATE TABLE finance_invoice_overdue (
    invoice_id uuid PRIMARY KEY REFERENCES finance_invoice,
    noted_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person
);
