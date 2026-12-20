-- Company-level DPIA screening and assessment register (UK GDPR / GDPR Article 35).
-- Narrative fields describe processing in categories; the actions refuse
-- individual identifiers. Revisions are append-only.

CREATE TABLE dpia_record (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    activity_id uuid NOT NULL REFERENCES processing_activity,
    title text NOT NULL CHECK (btrim(title) <> '' AND char_length(title) <= 120),
    -- Screening: which high-risk triggers were considered and which apply.
    triggers_considered text[] NOT NULL CHECK (processing_text_array_valid(triggers_considered, 1, 20, 120)),
    triggers_present text[] NOT NULL CHECK (processing_text_array_valid(triggers_present, 0, 20, 120)),
    screening_outcome text NOT NULL CHECK (screening_outcome IN ('dpia_required','not_required')),
    screening_rationale text NOT NULL CHECK (btrim(screening_rationale) <> '' AND char_length(screening_rationale) <= 2000),
    -- Assessment: only when the screening says a DPIA is required.
    purpose text CHECK (purpose IS NULL OR (btrim(purpose) <> '' AND char_length(purpose) <= 2000)),
    necessity_proportionality text CHECK (necessity_proportionality IS NULL OR (btrim(necessity_proportionality) <> '' AND char_length(necessity_proportionality) <= 2000)),
    data_flows text CHECK (data_flows IS NULL OR (btrim(data_flows) <> '' AND char_length(data_flows) <= 2000)),
    risks_to_individuals text CHECK (risks_to_individuals IS NULL OR (btrim(risks_to_individuals) <> '' AND char_length(risks_to_individuals) <= 2000)),
    mitigations text CHECK (mitigations IS NULL OR (btrim(mitigations) <> '' AND char_length(mitigations) <= 2000)),
    residual_risk text CHECK (residual_risk IS NULL OR residual_risk IN ('low','medium','high')),
    dpo_consulted boolean NOT NULL DEFAULT false,
    dpo_advice text CHECK (dpo_advice IS NULL OR (btrim(dpo_advice) <> '' AND char_length(dpo_advice) <= 2000)),
    decision text NOT NULL CHECK (decision IN ('pending','proceed','revise','prior_consultation')),
    decision_rationale text CHECK (decision_rationale IS NULL OR (btrim(decision_rationale) <> '' AND char_length(decision_rationale) <= 2000)),
    approved_by uuid REFERENCES person,
    approved_at timestamptz,
    owner_id uuid NOT NULL REFERENCES person,
    review_due_on date NOT NULL,
    status text NOT NULL CHECK (status IN ('screening','in_assessment','decided','closed')),
    CHECK (triggers_present <@ triggers_considered),
    -- Triggers present means a DPIA is required; none present means it is not.
    CHECK (cardinality(triggers_present) = 0 OR screening_outcome = 'dpia_required'),
    CHECK (screening_outcome = 'dpia_required' OR (
        purpose IS NULL AND necessity_proportionality IS NULL AND data_flows IS NULL
        AND risks_to_individuals IS NULL AND mitigations IS NULL AND residual_risk IS NULL
    )),
    CHECK (decision = 'pending' OR (decision_rationale IS NOT NULL)),
    -- A DPIA decision needs the full assessment.
    CHECK (decision = 'pending' OR screening_outcome = 'not_required' OR (
        purpose IS NOT NULL AND necessity_proportionality IS NOT NULL AND data_flows IS NOT NULL
        AND risks_to_individuals IS NOT NULL AND mitigations IS NOT NULL AND residual_risk IS NOT NULL
    )),
    -- High residual risk cannot simply proceed; it needs prior consultation or revision.
    CHECK (NOT (decision = 'proceed' AND residual_risk = 'high')),
    CHECK (dpo_advice IS NULL OR dpo_consulted),
    CHECK ((approved_by IS NULL) = (approved_at IS NULL)),
    CHECK (approved_by IS NULL OR decision <> 'pending')
);
CREATE INDEX dpia_record_company ON dpia_record (company_id, created_at DESC);

CREATE TABLE dpia_record_revision (
    id uuid PRIMARY KEY,
    dpia_id uuid NOT NULL REFERENCES dpia_record,
    revision_no integer NOT NULL CHECK (revision_no > 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_by uuid NOT NULL REFERENCES person,
    snapshot jsonb NOT NULL CHECK (jsonb_typeof(snapshot) = 'object'),
    UNIQUE (dpia_id, revision_no)
);

CREATE TRIGGER dpia_revision_append_only BEFORE UPDATE OR DELETE OR TRUNCATE
ON dpia_record_revision FOR EACH STATEMENT EXECUTE FUNCTION reject_audit_change();
CREATE TRIGGER dpia_record_no_delete BEFORE DELETE OR TRUNCATE
ON dpia_record FOR EACH STATEMENT EXECUTE FUNCTION reject_audit_change();

COMMENT ON TABLE dpia_record IS 'DPIA screening and assessment register: categories and narrative, no data-subject identifiers.';

CREATE VIEW dpia_record_read AS
SELECT
    d.id::text AS id, d.company_id, d.created_at AS sort_at,
    pa.data_type AS activity_data_type, pa.name AS activity_name,
    d.title, d.triggers_considered, d.triggers_present, d.screening_outcome,
    d.screening_rationale, d.purpose, d.necessity_proportionality, d.data_flows,
    d.risks_to_individuals, d.mitigations, d.residual_risk, d.dpo_consulted,
    d.dpo_advice, d.decision, d.decision_rationale,
    d.approved_by::text AS approved_by,
    to_char(d.approved_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS approved_at,
    d.owner_id::text AS owner_id, d.review_due_on::text AS review_due_on, d.status,
    to_char(d.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS recorded_at,
    to_char(d.updated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"') AS updated_at
FROM dpia_record d JOIN processing_activity pa ON pa.id = d.activity_id;
