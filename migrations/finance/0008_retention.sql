CREATE TABLE finance_retention_run (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    data_type text NOT NULL REFERENCES retention_rule(data_type),
    cut_off date NOT NULL,
    record_count bigint NOT NULL CHECK (record_count >= 0),
    reason text NOT NULL CHECK (char_length(trim(reason)) BETWEEN 3 AND 500)
);

-- Allow only the manual action to remove expired issued records. Lines cascade
-- after the parent is gone. Direct edits to issued lines remain forbidden.
CREATE OR REPLACE FUNCTION finance_invoice_frozen() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'finance_invoice' THEN
        IF OLD.status = 'issued' THEN
            IF TG_OP = 'DELETE' AND current_setting('app.finance_purge', true) = OLD.company_id::text
                AND EXISTS (
                    SELECT 1 FROM retention_rule r JOIN company c ON c.id = OLD.company_id
                    WHERE r.data_type = 'finance_invoices' AND r.in_force
                      AND OLD.issued_on < (now() AT TIME ZONE c.timezone)::date - r.retention_days
                ) THEN
                RETURN OLD;
            END IF;
            RAISE EXCEPTION 'finance.invoice_issued';
        END IF;
    ELSIF EXISTS (SELECT 1 FROM finance_invoice WHERE id = OLD.invoice_id AND status = 'issued') THEN
        RAISE EXCEPTION 'finance.invoice_issued';
    END IF;
    IF TG_OP = 'DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END $$;

-- Guard the newly granted DELETE operations independently of the screen.
CREATE FUNCTION finance_retention_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    company_key uuid;
    category text;
    record_date date;
BEGIN
    IF TG_TABLE_NAME = 'finance_customer' THEN
        company_key := OLD.company_id;
        category := 'finance_unused_customers';
        SELECT (OLD.updated_at AT TIME ZONE timezone)::date INTO record_date FROM company WHERE id=company_key;
    ELSIF TG_TABLE_NAME IN ('finance_estimate', 'finance_invoice') THEN
        company_key := OLD.company_id;
        IF TG_TABLE_NAME = 'finance_invoice' AND OLD.status = 'issued' THEN
            -- finance_invoice_frozen checks both the company and the period.
            RETURN OLD;
        END IF;
        IF OLD.status <> 'draft' THEN RAISE EXCEPTION 'finance.retention_refused'; END IF;
        category := 'finance_drafts';
        SELECT (OLD.updated_at AT TIME ZONE timezone)::date INTO record_date FROM company WHERE id=company_key;
    ELSE
        category := 'finance_invoices';
        SELECT company_id,issued_on INTO company_key,record_date FROM finance_invoice
            WHERE id=OLD.invoice_id AND status='issued';
    END IF;
    IF current_setting('app.finance_purge', true) = company_key::text AND EXISTS (
        SELECT 1 FROM retention_rule r JOIN company c ON c.id=company_key
        WHERE r.data_type=category AND r.in_force
          AND record_date < (now() AT TIME ZONE c.timezone)::date - r.retention_days
    ) THEN RETURN OLD; END IF;
    RAISE EXCEPTION 'finance.retention_refused';
END $$;

DO $$
DECLARE
    relation_name text;
BEGIN
    FOREACH relation_name IN ARRAY ARRAY['finance_customer','finance_invoice','finance_estimate',
        'finance_payment','finance_invoice_email','finance_reminder','finance_invoice_overdue']
    LOOP
        EXECUTE format('CREATE TRIGGER finance_retention_guard BEFORE DELETE ON %I
            FOR EACH ROW EXECUTE FUNCTION finance_retention_guard()', relation_name);
    END LOOP;
END $$;
