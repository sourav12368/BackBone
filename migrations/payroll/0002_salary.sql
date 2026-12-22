-- Pay details for one person. Salary (monthly, whole minor units) and bank details are sealed
-- by the application with core's field encryption, bound to this table, column and row, so a
-- raw dump holds only ciphertext. Keyed by person and company only; staff data stays in people.
CREATE TABLE payroll_salary (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    person_id uuid NOT NULL UNIQUE REFERENCES person,
    salary_enc bytea NOT NULL,
    bank_account_enc bytea,
    bank_sort_code_enc bytea
);
CREATE INDEX payroll_salary_company ON payroll_salary (company_id);
