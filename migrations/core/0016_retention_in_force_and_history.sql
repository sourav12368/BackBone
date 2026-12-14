-- Retention settings: a switch that does not read as "delete now", and an
-- append-only history with a reason for every change. See decision 0026.
--
-- `data_type` stays text because `processing_activity.retention_data_type`
-- references it by slug. The closed set is enforced in the domain
-- (`retention::DataType`); a database CHECK is deliberately not added, so a
-- value written by an older release is preserved rather than rejected on
-- upgrade, and the domain refuses new values before any write.

ALTER TABLE retention_rule ADD COLUMN in_force boolean NOT NULL DEFAULT false;
UPDATE retention_rule SET in_force = enabled;

COMMENT ON COLUMN retention_rule.in_force IS
    'Whether the rule is in force. Saving a rule never deletes anything: enforcement is a separate milestone.';

-- Both columns stay for one release (expand then contract). New code writes
-- `in_force`; the previous release writes `enabled`; the trigger keeps them the
-- same so either version reads the truth. Drop `enabled` when no install runs
-- the previous release.
CREATE FUNCTION retention_rule_switch_sync() RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.in_force IS DISTINCT FROM NEW.enabled THEN
            NEW.enabled := NEW.enabled OR NEW.in_force;
            NEW.in_force := NEW.enabled;
        END IF;
    ELSIF NEW.in_force IS DISTINCT FROM OLD.in_force THEN
        NEW.enabled := NEW.in_force;
    ELSIF NEW.enabled IS DISTINCT FROM OLD.enabled THEN
        NEW.in_force := NEW.enabled;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER retention_rule_switch_sync
    BEFORE INSERT OR UPDATE ON retention_rule
    FOR EACH ROW EXECUTE FUNCTION retention_rule_switch_sync();

CREATE TABLE retention_rule_revision (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    data_type text NOT NULL REFERENCES retention_rule (data_type),
    retention_days integer NOT NULL CHECK (retention_days BETWEEN 1 AND 36500),
    in_force boolean NOT NULL,
    justification text NOT NULL
        CHECK (char_length(btrim(justification)) BETWEEN 3 AND 500),
    revision_no integer NOT NULL CHECK (revision_no > 0),
    UNIQUE (data_type, revision_no)
);
CREATE INDEX retention_rule_revision_history
    ON retention_rule_revision (data_type, revision_no DESC);

COMMENT ON TABLE retention_rule_revision IS
    'Append-only history of retention rule changes, with the reason for each change. The app role has no UPDATE or DELETE grant.';
