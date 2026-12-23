-- Web attendance: one row per check-in, closed by the check-out. A person can have at most
-- one open row, which is what makes a second check-in without a check-out fail even when two
-- requests arrive at once.
CREATE TABLE people_attendance (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    person_id uuid NOT NULL REFERENCES person,
    -- The company-local calendar day of the check-in, fixed when it is recorded.
    work_date date NOT NULL,
    checked_in_at timestamptz NOT NULL,
    checked_out_at timestamptz,
    CHECK (checked_out_at IS NULL OR checked_out_at >= checked_in_at)
);

CREATE UNIQUE INDEX people_attendance_one_open ON people_attendance (person_id)
    WHERE checked_out_at IS NULL;
CREATE INDEX people_attendance_person ON people_attendance (person_id, work_date);
CREATE INDEX people_attendance_company_day ON people_attendance (company_id, work_date);
