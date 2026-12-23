-- Row-level security on the pay tables (decision 0048). The app role sees and writes only the
-- rows of the company named by `app.company`, which the action layer sets for every
-- transaction after it has worked out who is acting. With nothing set, no row is visible. The
-- owner role that runs migrations and backups is not subject to the policies.
ALTER TABLE payroll_pay_item ENABLE ROW LEVEL SECURITY;
ALTER TABLE payroll_salary ENABLE ROW LEVEL SECURITY;
ALTER TABLE payroll_run ENABLE ROW LEVEL SECURITY;
ALTER TABLE payroll_run_input ENABLE ROW LEVEL SECURITY;
ALTER TABLE payroll_run_line ENABLE ROW LEVEL SECURITY;
ALTER TABLE payroll_export ENABLE ROW LEVEL SECURITY;

CREATE POLICY company_rows ON payroll_pay_item
    USING (company_id = nullif(current_setting('app.company', true), '')::uuid)
    WITH CHECK (company_id = nullif(current_setting('app.company', true), '')::uuid);
CREATE POLICY company_rows ON payroll_salary
    USING (company_id = nullif(current_setting('app.company', true), '')::uuid)
    WITH CHECK (company_id = nullif(current_setting('app.company', true), '')::uuid);
CREATE POLICY company_rows ON payroll_run
    USING (company_id = nullif(current_setting('app.company', true), '')::uuid)
    WITH CHECK (company_id = nullif(current_setting('app.company', true), '')::uuid);
CREATE POLICY company_rows ON payroll_run_input
    USING (company_id = nullif(current_setting('app.company', true), '')::uuid)
    WITH CHECK (company_id = nullif(current_setting('app.company', true), '')::uuid);
CREATE POLICY company_rows ON payroll_run_line
    USING (company_id = nullif(current_setting('app.company', true), '')::uuid)
    WITH CHECK (company_id = nullif(current_setting('app.company', true), '')::uuid);
CREATE POLICY company_rows ON payroll_export
    USING (company_id = nullif(current_setting('app.company', true), '')::uuid)
    WITH CHECK (company_id = nullif(current_setting('app.company', true), '')::uuid);
