-- Recurring invoice templates. A run turns each due period into one draft invoice.
CREATE TABLE finance_recurring (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    owner_id uuid NOT NULL REFERENCES person,
    customer_id uuid NOT NULL REFERENCES finance_customer,
    currency text NOT NULL CHECK (currency IN ('GBP','EUR')),
    frequency text NOT NULL CHECK (frequency IN ('monthly','quarterly','yearly')),
    next_run_on date NOT NULL,
    -- The day of the month the template was anchored on, so 31 Jan steps to 28 Feb and then 31 Mar.
    anchor_day integer NOT NULL CHECK (anchor_day BETWEEN 1 AND 31),
    ends_on date,
    active boolean NOT NULL DEFAULT true,
    due_in_days integer NOT NULL DEFAULT 30 CHECK (due_in_days BETWEEN 0 AND 120),
    note text NOT NULL DEFAULT ''
);
CREATE INDEX finance_recurring_due ON finance_recurring (company_id, next_run_on) WHERE active;
CREATE INDEX finance_recurring_customer ON finance_recurring (customer_id);

CREATE TABLE finance_recurring_line (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    recurring_id uuid NOT NULL REFERENCES finance_recurring ON DELETE CASCADE,
    position integer NOT NULL CHECK (position >= 0),
    description text NOT NULL CHECK (description <> ''),
    quantity_milli bigint NOT NULL CHECK (quantity_milli >= 0),
    unit_price_minor bigint NOT NULL CHECK (unit_price_minor >= 0),
    vat_bp integer NOT NULL CHECK (vat_bp BETWEEN 0 AND 10000),
    UNIQUE (recurring_id, position)
);

-- finance_invoice.recurring_id has existed since 0001 without a target table.
ALTER TABLE finance_invoice ADD FOREIGN KEY (recurring_id) REFERENCES finance_recurring;
