-- Customers, estimates, invoices, numbering and payments. Amounts are whole minor units.
CREATE TABLE finance_customer (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    owner_id uuid NOT NULL REFERENCES person,
    name text NOT NULL CHECK (name <> ''),
    email text,
    address text NOT NULL DEFAULT '',
    country text NOT NULL CHECK (country ~ '^[A-Z]{2}$'),
    vat_number text,
    reverse_charge boolean NOT NULL DEFAULT false
);
CREATE UNIQUE INDEX finance_customer_name ON finance_customer (company_id, lower(name));

CREATE TABLE finance_estimate (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    owner_id uuid NOT NULL REFERENCES person,
    customer_id uuid NOT NULL REFERENCES finance_customer,
    currency text NOT NULL CHECK (currency IN ('GBP','EUR')),
    reverse_charge boolean NOT NULL,
    status text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft','converted')),
    valid_until date,
    note text NOT NULL DEFAULT '',
    net_minor bigint NOT NULL,
    vat_minor bigint NOT NULL,
    gross_minor bigint NOT NULL
);
CREATE INDEX finance_estimate_customer ON finance_estimate (customer_id);

CREATE TABLE finance_estimate_line (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    estimate_id uuid NOT NULL REFERENCES finance_estimate ON DELETE CASCADE,
    position integer NOT NULL CHECK (position >= 0),
    description text NOT NULL CHECK (description <> ''),
    quantity_milli bigint NOT NULL CHECK (quantity_milli >= 0),
    unit_price_minor bigint NOT NULL CHECK (unit_price_minor >= 0),
    vat_bp integer NOT NULL CHECK (vat_bp BETWEEN 0 AND 10000),
    net_minor bigint NOT NULL,
    vat_minor bigint NOT NULL,
    UNIQUE (estimate_id, position)
);

CREATE TABLE finance_invoice (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    owner_id uuid NOT NULL REFERENCES person,
    customer_id uuid NOT NULL REFERENCES finance_customer,
    kind text NOT NULL DEFAULT 'invoice' CHECK (kind IN ('invoice','credit')),
    status text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft','issued')),
    estimate_id uuid UNIQUE REFERENCES finance_estimate,
    credits_invoice_id uuid UNIQUE REFERENCES finance_invoice,
    recurring_id uuid,
    period_on date,
    number text,
    currency text NOT NULL CHECK (currency IN ('GBP','EUR')),
    reverse_charge boolean NOT NULL,
    issued_on date,
    due_on date,
    note text NOT NULL DEFAULT '',
    -- The customer's name, address and VAT number as they were when the invoice was issued.
    bill_to text,
    net_minor bigint NOT NULL,
    vat_minor bigint NOT NULL,
    gross_minor bigint NOT NULL,
    CHECK ((status = 'draft') = (number IS NULL)),
    CHECK ((status = 'draft') = (issued_on IS NULL)),
    CHECK ((kind = 'credit') = (credits_invoice_id IS NOT NULL)),
    CHECK ((recurring_id IS NULL) = (period_on IS NULL))
);
-- A number is never reused, whatever happens to the counter.
CREATE UNIQUE INDEX finance_invoice_number ON finance_invoice (company_id, number) WHERE number IS NOT NULL;
-- One invoice per template and period, however often the generator runs.
CREATE UNIQUE INDEX finance_invoice_period ON finance_invoice (recurring_id, period_on) WHERE recurring_id IS NOT NULL;
CREATE INDEX finance_invoice_customer ON finance_invoice (customer_id);

CREATE TABLE finance_invoice_line (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    invoice_id uuid NOT NULL REFERENCES finance_invoice ON DELETE CASCADE,
    position integer NOT NULL CHECK (position >= 0),
    description text NOT NULL CHECK (description <> ''),
    quantity_milli bigint NOT NULL CHECK (quantity_milli >= 0),
    unit_price_minor bigint NOT NULL CHECK (unit_price_minor >= 0),
    vat_bp integer NOT NULL CHECK (vat_bp BETWEEN 0 AND 10000),
    net_minor bigint NOT NULL,
    vat_minor bigint NOT NULL,
    UNIQUE (invoice_id, position)
);

-- The next number per company and kind. Locking the row serialises concurrent issues.
CREATE TABLE finance_number_counter (
    company_id uuid NOT NULL REFERENCES company,
    kind text NOT NULL CHECK (kind IN ('invoice','credit')),
    next_value bigint NOT NULL DEFAULT 1 CHECK (next_value >= 1),
    PRIMARY KEY (company_id, kind)
);

CREATE TABLE finance_payment (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    invoice_id uuid NOT NULL REFERENCES finance_invoice,
    paid_on date NOT NULL,
    amount_minor bigint NOT NULL CHECK (amount_minor > 0),
    method text NOT NULL DEFAULT '',
    reference text NOT NULL DEFAULT ''
);
CREATE INDEX finance_payment_invoice ON finance_payment (invoice_id);

-- An issued invoice is a legal record: its row and lines never change, and a credit
-- record is the only way to reverse one. Only draft invoices may be edited or removed.
CREATE FUNCTION finance_invoice_frozen() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'finance_invoice' THEN
        IF TG_OP = 'DELETE' THEN
            IF OLD.status = 'issued' THEN RAISE EXCEPTION 'finance.invoice_issued'; END IF;
            RETURN OLD;
        END IF;
        IF OLD.status = 'issued' THEN RAISE EXCEPTION 'finance.invoice_issued'; END IF;
        RETURN NEW;
    END IF;
    IF EXISTS (SELECT 1 FROM finance_invoice WHERE id = OLD.invoice_id AND status = 'issued') THEN
        RAISE EXCEPTION 'finance.invoice_issued';
    END IF;
    IF TG_OP = 'DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER finance_invoice_frozen BEFORE UPDATE OR DELETE ON finance_invoice
    FOR EACH ROW EXECUTE FUNCTION finance_invoice_frozen();
CREATE TRIGGER finance_invoice_line_frozen BEFORE UPDATE OR DELETE ON finance_invoice_line
    FOR EACH ROW EXECUTE FUNCTION finance_invoice_frozen();
-- Lines cannot be added to an issued invoice either.
CREATE FUNCTION finance_invoice_line_insert() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM finance_invoice WHERE id = NEW.invoice_id AND status = 'issued') THEN
        RAISE EXCEPTION 'finance.invoice_issued';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER finance_invoice_line_insert BEFORE INSERT ON finance_invoice_line
    FOR EACH ROW EXECUTE FUNCTION finance_invoice_line_insert();
