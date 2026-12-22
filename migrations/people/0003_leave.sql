-- Leave types and public holidays by country. Both are company settings.
CREATE TABLE people_leave_type (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    name text NOT NULL CHECK (name <> '' AND char_length(name) <= 40),
    paid boolean NOT NULL,
    -- The yearly allowance offered when a balance is set up; whole days only.
    default_days integer NOT NULL CHECK (default_days BETWEEN 0 AND 366)
);

CREATE UNIQUE INDEX people_leave_type_name ON people_leave_type (company_id, lower(name));

CREATE TABLE people_holiday (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    country char(2) NOT NULL CHECK (country ~ '^[A-Z]{2}$'),
    on_date date NOT NULL,
    name text NOT NULL CHECK (name <> '' AND char_length(name) <= 80),
    UNIQUE (company_id, country, on_date)
);

-- Leave allowance per person, leave type and calendar year, and the requests against it.
-- Days taken are never stored on the balance: they are summed from approved requests.
CREATE TABLE people_leave_balance (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    person_id uuid NOT NULL REFERENCES person,
    leave_type_id uuid NOT NULL REFERENCES people_leave_type,
    year integer NOT NULL CHECK (year BETWEEN 2000 AND 2100),
    allowance_days integer NOT NULL CHECK (allowance_days BETWEEN 0 AND 366),
    UNIQUE (person_id, leave_type_id, year)
);

CREATE TABLE people_leave_request (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    person_id uuid NOT NULL REFERENCES person,
    leave_type_id uuid NOT NULL REFERENCES people_leave_type,
    starts_on date NOT NULL,
    ends_on date NOT NULL,
    -- Working days counted when the request was made: weekdays minus the person's holidays.
    days integer NOT NULL CHECK (days BETWEEN 1 AND 366),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'declined')),
    decided_by uuid REFERENCES person,
    decided_at timestamptz,
    CHECK (ends_on >= starts_on),
    CHECK (extract(year FROM starts_on) = extract(year FROM ends_on)),
    CHECK ((status = 'pending') = (decided_by IS NULL AND decided_at IS NULL))
);

CREATE INDEX people_leave_request_person ON people_leave_request (person_id, starts_on);
CREATE INDEX people_leave_request_company_status ON people_leave_request (company_id, status);
