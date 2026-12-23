-- Row-level security on the personal tables (decision 0048). The app role sees and writes only
-- the rows of the company named by `app.company`, which the action layer sets for every
-- transaction after it has worked out who is acting. With nothing set, no row is visible. The
-- owner role that runs migrations and backups is not subject to the policies.
DO $rls$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY[
        'people_employee', 'people_attendance', 'people_leave_type', 'people_holiday',
        'people_leave_balance', 'people_leave_request', 'people_approval_link', 'people_document'
    ] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format(
            'CREATE POLICY company_rows ON %I
                 USING (company_id = nullif(current_setting(''app.company'', true), '''')::uuid)
                 WITH CHECK (company_id = nullif(current_setting(''app.company'', true), '''')::uuid)', t);
    END LOOP;
END
$rls$;
