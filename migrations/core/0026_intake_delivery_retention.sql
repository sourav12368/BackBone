-- A retention rule for the records of intake deliveries (decision 0043, amendment). It starts
-- out of force with the longest period, like every other seeded rule, so nothing is removed
-- until the owner chooses a period and puts it in force.
INSERT INTO retention_rule (id, created_by, data_type, retention_days, enabled)
SELECT gen_random_uuid(), c.created_by, 'intake_deliveries', 36500, false
FROM company c
ON CONFLICT (data_type) DO NOTHING;

CREATE INDEX intake_delivery_created ON intake_delivery (created_at);
