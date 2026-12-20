-- Company-level personal-data breach register (UK GDPR / GDPR Articles 33 and 34).
-- The register holds categories and aggregate counts only. Individual
-- data-subject identifiers never belong in these columns; the actions refuse
-- them. Revisions are append-only and nothing here sends a notification.

CREATE TABLE breach_incident (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    -- When the organisation first became aware, as first entered. Never changes.
    aware_at_original timestamptz NOT NULL,
    -- The current awareness time; a correction changes this and is revisioned.
    aware_at timestamptz NOT NULL,
    -- When the server first stored the incident. Set by the database, never by the caller.
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    incident_started_at timestamptz,
    incident_ended_at timestamptz,
    title text NOT NULL CHECK (btrim(title) <> '' AND char_length(title) <= 120),
    nature text[] NOT NULL CHECK (
        cardinality(nature) BETWEEN 1 AND 3
        AND nature <@ ARRAY['confidentiality','integrity','availability']::text[]
    ),
    description text NOT NULL CHECK (btrim(description) <> '' AND char_length(description) <= 2000),
    systems_affected text[] NOT NULL CHECK (processing_text_array_valid(systems_affected, 1, 20, 120)),
    data_categories text[] NOT NULL CHECK (processing_text_array_valid(data_categories, 1, 20, 120)),
    approx_data_subjects integer CHECK (approx_data_subjects >= 0),
    approx_records integer CHECK (approx_records >= 0),
    likely_consequences text NOT NULL CHECK (btrim(likely_consequences) <> '' AND char_length(likely_consequences) <= 2000),
    containment text NOT NULL CHECK (btrim(containment) <> '' AND char_length(containment) <= 2000),
    remediation text CHECK (remediation IS NULL OR (btrim(remediation) <> '' AND char_length(remediation) <= 2000)),
    processing_role text NOT NULL CHECK (processing_role IN ('controller','processor','joint_controller')),
    controller_contact text CHECK (controller_contact IS NULL OR (btrim(controller_contact) <> '' AND char_length(controller_contact) <= 254)),
    privacy_contact text NOT NULL CHECK (btrim(privacy_contact) <> '' AND char_length(privacy_contact) <= 254),
    risk_assessment text NOT NULL CHECK (risk_assessment IN ('unlikely','risk','high_risk')),
    authority_decision text NOT NULL CHECK (authority_decision IN ('pending','notify','no_notify')),
    authority_rationale text CHECK (authority_rationale IS NULL OR (btrim(authority_rationale) <> '' AND char_length(authority_rationale) <= 2000)),
    authority_notified_at timestamptz,
    authority_reference text CHECK (authority_reference IS NULL OR (btrim(authority_reference) <> '' AND char_length(authority_reference) <= 120)),
    individuals_decision text NOT NULL CHECK (individuals_decision IN ('pending','notify','no_notify')),
    individuals_rationale text CHECK (individuals_rationale IS NULL OR (btrim(individuals_rationale) <> '' AND char_length(individuals_rationale) <= 2000)),
    individuals_notified_at timestamptz,
    individuals_reference text CHECK (individuals_reference IS NULL OR (btrim(individuals_reference) <> '' AND char_length(individuals_reference) <= 120)),
    status text NOT NULL CHECK (status IN ('open','under_review','closed')),
    owner_id uuid NOT NULL REFERENCES person,
    review_due_on date,
    follow_ups jsonb NOT NULL DEFAULT '[]' CHECK (
        jsonb_typeof(follow_ups) = 'array' AND jsonb_array_length(follow_ups) <= 20
    ),
    CHECK (incident_ended_at IS NULL OR incident_started_at IS NULL OR incident_ended_at >= incident_started_at),
    -- A decision other than "pending" needs its reasons on the record.
    CHECK (authority_decision = 'pending' OR authority_rationale IS NOT NULL),
    CHECK (individuals_decision = 'pending' OR individuals_rationale IS NOT NULL),
    -- A notification date only exists for a decision to notify.
    CHECK (authority_notified_at IS NULL OR authority_decision = 'notify'),
    CHECK (individuals_notified_at IS NULL OR individuals_decision = 'notify'),
    CHECK (authority_reference IS NULL OR authority_notified_at IS NOT NULL),
    CHECK (individuals_reference IS NULL OR individuals_notified_at IS NOT NULL),
    -- A processor reports to the controller, so it names who that is.
    CHECK (processing_role = 'controller' OR controller_contact IS NOT NULL)
);

CREATE INDEX breach_incident_company ON breach_incident (company_id, recorded_at DESC);

CREATE TABLE breach_incident_revision (
    id uuid PRIMARY KEY,
    incident_id uuid NOT NULL REFERENCES breach_incident,
    revision_no integer NOT NULL CHECK (revision_no > 0),
    -- The server's clock for this revision, separate from the awareness time.
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_by uuid NOT NULL REFERENCES person,
    snapshot jsonb NOT NULL CHECK (jsonb_typeof(snapshot) = 'object'),
    UNIQUE (incident_id, revision_no)
);

-- The original awareness time and the first storage time are evidence.
CREATE FUNCTION breach_incident_keep_evidence() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.aware_at_original IS DISTINCT FROM OLD.aware_at_original
       OR NEW.recorded_at IS DISTINCT FROM OLD.recorded_at
       OR NEW.company_id IS DISTINCT FROM OLD.company_id THEN
        RAISE EXCEPTION 'breach.evidence_immutable';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER breach_incident_evidence BEFORE UPDATE ON breach_incident
FOR EACH ROW EXECUTE FUNCTION breach_incident_keep_evidence();
CREATE TRIGGER breach_incident_no_delete BEFORE DELETE OR TRUNCATE ON breach_incident
FOR EACH STATEMENT EXECUTE FUNCTION reject_audit_change();

CREATE TRIGGER breach_revision_append_only BEFORE UPDATE OR DELETE OR TRUNCATE
ON breach_incident_revision FOR EACH STATEMENT EXECUTE FUNCTION reject_audit_change();

-- Read model: UTC text timestamps (the same wherever the server runs) and the
-- 72-hour review clock, computed from the instant and never from a time zone.
CREATE VIEW breach_incident_read AS
SELECT
    b.id::text AS id,
    b.company_id,
    b.aware_at AS sort_at,
    b.title, b.status,
    to_char(b.aware_at_original AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS aware_at_original,
    to_char(b.aware_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS aware_at,
    to_char(b.recorded_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS recorded_at,
    to_char((b.aware_at + interval '72 hours') AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS review_due_at,
    b.recorded_at > b.aware_at + interval '72 hours' AS late_entry,
    to_char(b.incident_started_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS incident_started_at,
    to_char(b.incident_ended_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS incident_ended_at,
    b.nature, b.description, b.systems_affected, b.data_categories,
    b.approx_data_subjects, b.approx_records, b.likely_consequences, b.containment,
    b.remediation, b.processing_role, b.controller_contact, b.privacy_contact,
    b.risk_assessment, b.authority_decision, b.authority_rationale,
    to_char(b.authority_notified_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS authority_notified_at,
    b.authority_reference, b.individuals_decision, b.individuals_rationale,
    to_char(b.individuals_notified_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS individuals_notified_at,
    b.individuals_reference, b.owner_id::text AS owner_id,
    b.review_due_on::text AS review_due_on, b.follow_ups::text AS follow_ups,
    to_char(b.updated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS updated_at
FROM breach_incident b;

COMMENT ON TABLE breach_incident IS
    'Personal-data breach register: categories and aggregate counts only, no data-subject identifiers.';
COMMENT ON TABLE breach_incident_revision IS
    'Append-only snapshots of every breach record change; a trigger rejects update and delete.';
