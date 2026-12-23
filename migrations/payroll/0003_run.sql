-- One monthly run: draft, review, approved, locked. `preparers` lists everyone who created,
-- calculated or submitted it; none of them may approve it (also a CHECK below).
CREATE TABLE payroll_run (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    period text NOT NULL CHECK (period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    status text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'review', 'approved', 'locked')),
    revision integer NOT NULL DEFAULT 0,
    stale boolean NOT NULL DEFAULT true,
    preparers uuid[] NOT NULL,
    calculated_at timestamptz,
    submitted_at timestamptz,
    approved_by uuid REFERENCES person,
    approved_at timestamptz,
    locked_by uuid REFERENCES person,
    locked_at timestamptz,
    line_count integer NOT NULL DEFAULT 0,
    gross_total bigint NOT NULL DEFAULT 0,
    deduction_total bigint NOT NULL DEFAULT 0,
    net_total bigint NOT NULL DEFAULT 0,
    UNIQUE (company_id, period),
    CHECK (approved_by IS NULL OR NOT (approved_by = ANY (preparers))),
    CHECK (status NOT IN ('approved', 'locked') OR approved_by IS NOT NULL),
    CHECK (status <> 'locked' OR locked_by IS NOT NULL)
);

-- Inputs the preparer supplies for one person and one run, in whole numbers (hours, minor units).
CREATE TABLE payroll_run_input (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    run_id uuid NOT NULL REFERENCES payroll_run,
    person_id uuid NOT NULL REFERENCES person,
    name text NOT NULL CHECK (name ~ '^[a-z_][a-z0-9_]{0,39}$'),
    value bigint NOT NULL CHECK (abs(value) <= 1000000000000),
    UNIQUE (run_id, person_id, name)
);

-- One person's result and workings for one calculation of a run. Append only: a new
-- calculation adds rows with the next revision, and the run says which revision is current.
-- The workings (salary, inputs, every formula and result) are sealed like the salary.
CREATE TABLE payroll_run_line (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    run_id uuid NOT NULL REFERENCES payroll_run,
    person_id uuid NOT NULL REFERENCES person,
    revision integer NOT NULL CHECK (revision > 0),
    workings_enc bytea NOT NULL,
    UNIQUE (run_id, person_id, revision)
);

-- Every export of a locked run, kept as a record next to the audit entry.
CREATE TABLE payroll_export (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    run_id uuid NOT NULL REFERENCES payroll_run,
    format text NOT NULL CHECK (format IN ('provider_csv')),
    row_count integer NOT NULL
);

-- A locked run, its inputs and its lines never change, whoever asks and however. The
-- actions refuse first; these triggers are the second line of defence for everything else.
CREATE FUNCTION payroll_run_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.status <> 'draft' THEN
            RAISE EXCEPTION 'payroll run % is not a draft and cannot be deleted', OLD.id
                USING ERRCODE = 'integrity_constraint_violation';
        END IF;
        RETURN OLD;
    END IF;
    IF OLD.status = 'locked' THEN
        RAISE EXCEPTION 'payroll run % is locked', OLD.id
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    IF NEW.status <> OLD.status AND (OLD.status, NEW.status) NOT IN
        (('draft', 'review'), ('review', 'draft'), ('review', 'approved'), ('approved', 'locked')) THEN
        RAISE EXCEPTION 'payroll run % cannot go from % to %', OLD.id, OLD.status, NEW.status
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER payroll_run_guard BEFORE UPDATE OR DELETE ON payroll_run
    FOR EACH ROW EXECUTE FUNCTION payroll_run_guard();

-- Inputs change only while the run is a draft.
CREATE FUNCTION payroll_run_input_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    state text;
BEGIN
    SELECT status INTO state FROM payroll_run
        WHERE id = CASE WHEN TG_OP = 'DELETE' THEN OLD.run_id ELSE NEW.run_id END;
    IF state IS DISTINCT FROM 'draft' THEN
        RAISE EXCEPTION 'payroll run inputs change only while the run is a draft'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    RETURN CASE WHEN TG_OP = 'DELETE' THEN OLD ELSE NEW END;
END $$;

CREATE TRIGGER payroll_run_input_guard BEFORE INSERT OR UPDATE OR DELETE ON payroll_run_input
    FOR EACH ROW EXECUTE FUNCTION payroll_run_input_guard();

-- Lines are added only to a draft run and are never changed or removed.
CREATE FUNCTION payroll_run_line_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    state text;
BEGIN
    IF TG_OP <> 'INSERT' THEN
        RAISE EXCEPTION 'payroll run lines are never changed or removed'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    SELECT status INTO state FROM payroll_run WHERE id = NEW.run_id;
    IF state IS DISTINCT FROM 'draft' THEN
        RAISE EXCEPTION 'payroll run lines are added only while the run is a draft'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER payroll_run_line_guard BEFORE INSERT OR UPDATE OR DELETE ON payroll_run_line
    FOR EACH ROW EXECUTE FUNCTION payroll_run_line_guard();
