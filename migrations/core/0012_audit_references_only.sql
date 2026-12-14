-- The audit log is accountability evidence, not a second copy of personal data.
-- Rows carry references (actor, action, subject); free text is personal data by
-- default and is never written here. See decision 0027.
--
-- `before` and `after` stay in place for the previous release (expand then
-- contract) but are never written: the application role may insert only the
-- reference columns, set in deploy/init-app.sh.

COMMENT ON TABLE audit_entry IS
    'Append-only accountability log. Stores references only, never personal field values or free text.';
COMMENT ON COLUMN audit_entry.before IS
    'Reserved. Never written by the application role; personal field values do not belong here.';
COMMENT ON COLUMN audit_entry.after IS
    'Reserved. Never written by the application role; personal field values do not belong here.';
