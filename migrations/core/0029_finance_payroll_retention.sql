-- Retention rules for finance and payroll records (decision 0049). Like every seeded rule they
-- start out of force with the longest period, so nothing can be erased until someone with
-- admin settings saves a period and puts the rule in force.
INSERT INTO retention_rule (id, created_by, data_type, retention_days, enabled)
SELECT gen_random_uuid(), c.created_by, t.data_type, 36500, false
FROM company c
CROSS JOIN (VALUES
    ('finance_invoices'), ('finance_email_addresses'), ('finance_unused_customers'),
    ('finance_drafts'), ('payroll_runs'), ('payroll_exports')
) AS t(data_type)
ON CONFLICT (data_type) DO NOTHING;
