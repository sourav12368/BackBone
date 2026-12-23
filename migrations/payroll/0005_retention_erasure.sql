-- Erasure of old payroll records, by hand, after the owner has put a retention period in force
-- (decision 0049). Expand only: the previous release never deletes any of these rows, so it is
-- unaffected. The database itself decides whether a delete is allowed; no code path can switch
-- the guards off.

-- The cut-off date for a retention rule: today in the company's timezone minus the saved
-- period. Null while the rule is not in force (or does not exist), which means nothing may be
-- erased. A record is old enough when its date is strictly before the cut-off, which is the
-- same as "its date plus the period is in the past".
CREATE FUNCTION payroll_retention_cutoff(p_company uuid, p_type text) RETURNS date
    LANGUAGE sql STABLE AS $$
    SELECT (now() AT TIME ZONE c.timezone)::date - r.retention_days
    FROM retention_rule r, company c
    WHERE r.data_type = p_type AND r.in_force AND c.id = p_company
$$;

-- The last day of a run's month (`YYYY-MM`).
CREATE FUNCTION payroll_period_end(p_period text) RETURNS date
    LANGUAGE sql IMMUTABLE AS $$
    SELECT (to_date(p_period, 'YYYY-MM') + interval '1 month')::date - 1
$$;

-- True when the locked run `p_run` ended before the cut-off of the payroll_runs rule.
CREATE FUNCTION payroll_run_erasable(p_run uuid) RETURNS boolean
    LANGUAGE sql STABLE AS $$
    SELECT COALESCE(bool_or(r.status = 'locked'
        AND payroll_period_end(r.period) < payroll_retention_cutoff(r.company_id, 'payroll_runs')), false)
    FROM payroll_run r WHERE r.id = p_run
$$;

-- One row for every erasure someone ran: how many records, the cut-off date and the reason
-- they gave. Counts and a reason only, no personal data. Append only.
CREATE TABLE payroll_retention_erasure (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    data_type text NOT NULL CHECK (data_type IN ('payroll_runs', 'payroll_exports')),
    record_count integer NOT NULL CHECK (record_count >= 0),
    cut_off date NOT NULL,
    reason text NOT NULL CHECK (char_length(reason) BETWEEN 3 AND 500)
);

ALTER TABLE payroll_retention_erasure ENABLE ROW LEVEL SECURITY;
CREATE POLICY company_rows ON payroll_retention_erasure
    USING (company_id = nullif(current_setting('app.company', true), '')::uuid)
    WITH CHECK (company_id = nullif(current_setting('app.company', true), '')::uuid);

CREATE FUNCTION payroll_retention_erasure_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'payroll retention erasure records are never changed or removed'
        USING ERRCODE = 'integrity_constraint_violation';
END $$;

CREATE TRIGGER payroll_retention_erasure_guard BEFORE UPDATE OR DELETE ON payroll_retention_erasure
    FOR EACH ROW EXECUTE FUNCTION payroll_retention_erasure_guard();

-- Runs: nothing is deleted except a locked run, and only while the payroll_runs rule is in
-- force and the run's last day is before the cut-off. (No action ever deleted a draft, so
-- draft deletes are no longer allowed either: the app role is given DELETE and must be able
-- to delete nothing else.) Every update of a locked run is refused as before.
CREATE OR REPLACE FUNCTION payroll_run_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.status = 'locked' THEN
            IF payroll_retention_cutoff(OLD.company_id, 'payroll_runs') IS NULL THEN
                RAISE EXCEPTION 'payroll run % is locked and the payroll_runs retention period is not in force', OLD.id
                    USING ERRCODE = 'integrity_constraint_violation';
            END IF;
            IF NOT payroll_run_erasable(OLD.id) THEN
                RAISE EXCEPTION 'payroll run % is locked and is not older than the retention period', OLD.id
                    USING ERRCODE = 'integrity_constraint_violation';
            END IF;
            RETURN OLD;
        END IF;
        RAISE EXCEPTION 'payroll run % is not locked and cannot be deleted', OLD.id
            USING ERRCODE = 'integrity_constraint_violation';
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

-- Inputs change only while the run is a draft; they are deleted only with a locked run that
-- is old enough to erase.
CREATE OR REPLACE FUNCTION payroll_run_input_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    state text;
BEGIN
    SELECT status INTO state FROM payroll_run
        WHERE id = CASE WHEN TG_OP = 'DELETE' THEN OLD.run_id ELSE NEW.run_id END;
    IF TG_OP = 'DELETE' THEN
        IF payroll_run_erasable(OLD.run_id) THEN
            RETURN OLD;
        END IF;
        RAISE EXCEPTION 'payroll run inputs are removed only with a locked run older than its retention period'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    IF state IS DISTINCT FROM 'draft' THEN
        RAISE EXCEPTION 'payroll run inputs change only while the run is a draft'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    RETURN CASE WHEN TG_OP = 'DELETE' THEN OLD ELSE NEW END;
END $$;

-- Lines are added only to a draft run and are never changed. They may be deleted only with a
-- run that is old enough to erase.
CREATE OR REPLACE FUNCTION payroll_run_line_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    state text;
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF payroll_run_erasable(OLD.run_id) THEN
            RETURN OLD;
        END IF;
        RAISE EXCEPTION 'payroll run lines are removed only with a locked run older than its retention period'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    IF TG_OP <> 'INSERT' THEN
        RAISE EXCEPTION 'payroll run lines are never changed'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    SELECT status INTO state FROM payroll_run WHERE id = NEW.run_id;
    IF state IS DISTINCT FROM 'draft' THEN
        RAISE EXCEPTION 'payroll run lines are added only while the run is a draft'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    RETURN NEW;
END $$;

-- Export records are never changed. One may be deleted when the payroll_exports rule is in
-- force and the record was made before its cut-off, or together with its run when that run is
-- old enough to erase.
CREATE FUNCTION payroll_export_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    cutoff date;
BEGIN
    IF TG_OP <> 'DELETE' THEN
        RAISE EXCEPTION 'payroll export records are never changed'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    cutoff := payroll_retention_cutoff(OLD.company_id, 'payroll_exports');
    IF cutoff IS NOT NULL AND (SELECT (OLD.created_at AT TIME ZONE c.timezone)::date
                               FROM company c WHERE c.id = OLD.company_id) < cutoff THEN
        RETURN OLD;
    END IF;
    IF payroll_run_erasable(OLD.run_id) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'payroll export records are removed only after their retention period is in force and has passed'
        USING ERRCODE = 'integrity_constraint_violation';
END $$;

CREATE TRIGGER payroll_export_guard BEFORE UPDATE OR DELETE ON payroll_export
    FOR EACH ROW EXECUTE FUNCTION payroll_export_guard();
