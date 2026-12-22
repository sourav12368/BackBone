-- A pay item is a named formula. `name` is the variable later formulas use to read its
-- result, so it never changes once saved. Items run in `position` order; a formula may read
-- `salary`, a run input, or an item with a lower position (checked when it is saved).
CREATE TABLE payroll_pay_item (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    name text NOT NULL CHECK (name ~ '^[a-z_][a-z0-9_]{0,39}$' AND name <> 'salary'),
    label text NOT NULL CHECK (label <> '' AND char_length(label) <= 80),
    kind text NOT NULL CHECK (kind IN ('earning', 'deduction')),
    formula text NOT NULL CHECK (formula <> '' AND char_length(formula) <= 500),
    position integer NOT NULL CHECK (position > 0),
    active boolean NOT NULL DEFAULT true,
    UNIQUE (company_id, name),
    UNIQUE (company_id, position)
);
