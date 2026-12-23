-- Expand-only hardening for finance retention erasure (decision 0049).
-- 1. Keep finance_retention_run append-only even against privileged SQL mistakes,
--    and restrict its data_type to the four finance retention categories.
-- 2. Enforce the credit-note aging invariant inside the database delete triggers
--    (order-safe for multi-row DELETE statements), matching finance::actions::retention.

ALTER TABLE finance_retention_run
    ADD CONSTRAINT finance_retention_run_data_type_check
    CHECK (data_type IN (
        'finance_invoices',
        'finance_email_addresses',
        'finance_unused_customers',
        'finance_drafts'
    ));

CREATE FUNCTION finance_retention_run_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'finance retention run records are never changed or removed'
        USING ERRCODE = 'integrity_constraint_violation';
END $$;

CREATE TRIGGER finance_retention_run_guard BEFORE UPDATE OR DELETE ON finance_retention_run
    FOR EACH ROW EXECUTE FUNCTION finance_retention_run_guard();

-- Helper: true when issued invoice/credit `p_invoice` belongs to `p_company`, is older than
-- the in-force `finance_invoices` cut-off, and has no linked credit note or original invoice
-- that is newer, unissued, or in another company. Using NOT EXISTS for both directions is
-- order-safe when a single DELETE statement removes an invoice and its credit note together.
CREATE FUNCTION finance_invoice_purgeable(p_invoice uuid, p_company uuid) RETURNS boolean
    LANGUAGE sql STABLE AS $$
    SELECT EXISTS (
        SELECT 1
        FROM finance_invoice i
        JOIN company c ON c.id = i.company_id
        JOIN retention_rule r ON r.data_type = 'finance_invoices' AND r.in_force
        WHERE i.id = p_invoice
          AND i.company_id = p_company
          AND i.status = 'issued'
          AND i.issued_on < (now() AT TIME ZONE c.timezone)::date - r.retention_days
          AND NOT EXISTS (
              SELECT 1 FROM finance_invoice cr
              WHERE cr.credits_invoice_id = i.id
                AND (
                    cr.company_id <> p_company
                    OR cr.issued_on IS NULL
                    OR cr.issued_on >= (now() AT TIME ZONE c.timezone)::date - r.retention_days
                )
          )
          AND (
              i.credits_invoice_id IS NULL
              OR NOT EXISTS (
                  SELECT 1 FROM finance_invoice orig
                  WHERE orig.id = i.credits_invoice_id
                    AND (
                        orig.company_id <> p_company
                        OR orig.issued_on IS NULL
                        OR orig.issued_on >= (now() AT TIME ZONE c.timezone)::date - r.retention_days
                    )
              )
          )
    )
$$;

CREATE OR REPLACE FUNCTION finance_invoice_frozen() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'finance_invoice' THEN
        IF OLD.status = 'issued' THEN
            IF TG_OP = 'DELETE'
                AND current_setting('app.finance_purge', true) = OLD.company_id::text
                AND finance_invoice_purgeable(OLD.id, OLD.company_id) THEN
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

CREATE OR REPLACE FUNCTION finance_retention_guard() RETURNS trigger LANGUAGE plpgsql AS $$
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
            -- finance_invoice_frozen checks company, period and credit-note aging.
            RETURN OLD;
        END IF;
        IF OLD.status <> 'draft' THEN RAISE EXCEPTION 'finance.retention_refused'; END IF;
        category := 'finance_drafts';
        SELECT (OLD.updated_at AT TIME ZONE timezone)::date INTO record_date FROM company WHERE id=company_key;
    ELSE
        SELECT company_id INTO company_key FROM finance_invoice
            WHERE id = OLD.invoice_id AND status = 'issued';
        IF company_key IS NOT NULL
            AND current_setting('app.finance_purge', true) = company_key::text
            AND finance_invoice_purgeable(OLD.invoice_id, company_key) THEN
            RETURN OLD;
        END IF;
        RAISE EXCEPTION 'finance.retention_refused';
    END IF;
    IF current_setting('app.finance_purge', true) = company_key::text AND EXISTS (
        SELECT 1 FROM retention_rule r JOIN company c ON c.id=company_key
        WHERE r.data_type=category AND r.in_force
          AND record_date < (now() AT TIME ZONE c.timezone)::date - r.retention_days
    ) THEN RETURN OLD; END IF;
    RAISE EXCEPTION 'finance.retention_refused';
END $$;
