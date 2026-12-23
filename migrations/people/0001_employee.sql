-- A staff profile: one per person. Identity numbers are sealed by the application with
-- core's field encryption (bound to this table, column and row), so a raw dump holds only
-- ciphertext. The *_enc columns are never selected by screens or exports.
CREATE TABLE people_employee (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    person_id uuid NOT NULL UNIQUE REFERENCES person,
    job_title text NOT NULL CHECK (job_title <> '' AND char_length(job_title) <= 80),
    manager_id uuid REFERENCES person,
    country char(2) CHECK (country IS NULL OR country ~ '^[A-Z]{2}$'),
    start_date date NOT NULL,
    end_date date,
    id_number_enc bytea,
    national_insurance_enc bytea,
    CHECK (end_date IS NULL OR end_date >= start_date),
    CHECK (manager_id IS NULL OR manager_id <> person_id)
);

CREATE INDEX people_employee_company ON people_employee (company_id);
CREATE INDEX people_employee_manager ON people_employee (manager_id);
