-- Explicit delegation for scheduled work (ADR 0036 and 0037). A row says that one
-- person lets one scheduled subject, such as a recurring duty, act as them for one
-- revision, destination project and assignee. Saving the subject never creates one.
-- Rows are never deleted: revoking sets `revoked_at`.
CREATE TABLE scheduler_delegation (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    delegator uuid NOT NULL REFERENCES person,
    plugin text NOT NULL CHECK (plugin ~ '^[a-z][a-z0-9_]{0,63}$'),
    subject uuid NOT NULL,
    revision integer NOT NULL CHECK (revision > 0),
    project_id uuid NOT NULL,
    assignee_id uuid NOT NULL REFERENCES person,
    revoked_at timestamptz
);

-- At most one live delegation per subject.
CREATE UNIQUE INDEX scheduler_delegation_live
    ON scheduler_delegation (plugin, subject) WHERE revoked_at IS NULL;
