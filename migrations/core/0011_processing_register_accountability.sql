CREATE FUNCTION processing_text_array_valid(
    vals text[],
    minimum_count integer,
    maximum_count integer,
    maximum_length integer
) RETURNS boolean
LANGUAGE sql
IMMUTABLE
AS $$
    SELECT cardinality(vals) BETWEEN minimum_count AND maximum_count
       AND NOT EXISTS (
           SELECT 1
           FROM unnest(vals) AS entries(value)
           WHERE btrim(value) = '' OR char_length(btrim(value)) > maximum_length
       );
$$;

ALTER TABLE processing_activity
    ADD COLUMN controller_name text NOT NULL DEFAULT 'Needs review',
    ADD COLUMN controller_contact text NOT NULL DEFAULT 'Needs review',
    ADD COLUMN privacy_contact text NOT NULL DEFAULT 'Needs review',
    ADD COLUMN processing_role text NOT NULL DEFAULT 'controller'
        CHECK (processing_role IN ('controller', 'processor', 'joint_controller')),
    ADD COLUMN subprocessor_categories text[] NOT NULL DEFAULT '{}',
    ADD COLUMN special_category_data boolean NOT NULL DEFAULT false,
    ADD COLUMN special_category_condition text,
    ADD COLUMN consent_purpose text,
    ADD COLUMN legitimate_interest_reference text,
    ADD COLUMN reviewed_at timestamptz,
    ADD COLUMN next_review_at date NOT NULL DEFAULT (CURRENT_DATE + 90);

UPDATE processing_activity
SET legitimate_interest_reference = 'Needs review: document the legitimate-interests assessment.'
WHERE lawful_basis = 'legitimate_interests'
  AND legitimate_interest_reference IS NULL;

UPDATE processing_activity
SET consent_purpose = 'needs_review'
WHERE lawful_basis = 'consent'
  AND consent_purpose IS NULL;

ALTER TABLE processing_activity
    ADD CONSTRAINT processing_activity_name_valid
        CHECK (btrim(name) <> '' AND char_length(btrim(name)) <= 120),
    ADD CONSTRAINT processing_activity_purpose_valid
        CHECK (btrim(purpose) <> '' AND char_length(btrim(purpose)) <= 1000),
    ADD CONSTRAINT processing_activity_retention_criteria_valid
        CHECK (btrim(retention_criteria) <> '' AND char_length(btrim(retention_criteria)) <= 500),
    ADD CONSTRAINT processing_activity_security_measures_valid
        CHECK (btrim(security_measures) <> '' AND char_length(btrim(security_measures)) <= 1000),
    ADD CONSTRAINT processing_activity_categories_valid
        CHECK (
            processing_text_array_valid(data_subject_categories, 1, 20, 120)
            AND processing_text_array_valid(personal_data_categories, 1, 20, 120)
            AND processing_text_array_valid(recipient_categories, 1, 20, 120)
            AND processing_text_array_valid(subprocessor_categories, 0, 20, 120)
        ),
    ADD CONSTRAINT processing_activity_controller_valid
        CHECK (
            btrim(controller_name) <> '' AND char_length(btrim(controller_name)) <= 254
            AND btrim(controller_contact) <> '' AND char_length(btrim(controller_contact)) <= 254
            AND btrim(privacy_contact) <> '' AND char_length(btrim(privacy_contact)) <= 254
        ),
    ADD CONSTRAINT processing_activity_special_category_valid
        CHECK (
            (special_category_data AND special_category_condition IS NOT NULL
                AND btrim(special_category_condition) <> ''
                AND char_length(btrim(special_category_condition)) <= 500)
            OR
            (NOT special_category_data AND special_category_condition IS NULL)
        ),
    ADD CONSTRAINT processing_activity_consent_purpose_valid
        CHECK (
            (lawful_basis = 'consent' AND consent_purpose IS NOT NULL
                AND consent_purpose ~ '^[a-z][a-z0-9_]{0,63}
            OR
            (lawful_basis <> 'consent' AND consent_purpose IS NULL)
        ),
    ADD CONSTRAINT processing_activity_legitimate_interest_valid
        CHECK (
            (lawful_basis = 'legitimate_interests' AND legitimate_interest_reference IS NOT NULL
                AND btrim(legitimate_interest_reference) <> ''
                AND char_length(btrim(legitimate_interest_reference)) <= 500)
            OR
            (lawful_basis <> 'legitimate_interests' AND legitimate_interest_reference IS NULL)
        );

CREATE TABLE processing_activity_revision (
    id uuid PRIMARY KEY,
    activity_id uuid NOT NULL REFERENCES processing_activity,
    revision_no integer NOT NULL CHECK (revision_no > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    snapshot jsonb NOT NULL CHECK (jsonb_typeof(snapshot) = 'object'),
    UNIQUE (activity_id, revision_no)
);

CREATE INDEX processing_activity_revision_history
    ON processing_activity_revision (activity_id, revision_no DESC);

COMMENT ON COLUMN retention_rule.data_type IS
    'Globally unique for the current single-company-per-Backbone-install model; revisit for multi-company hosting.';
COMMENT ON TABLE processing_activity_revision IS
    'Append-only snapshots of company-level processing register changes; app role has no UPDATE or DELETE grant.';
)
            OR
            (lawful_basis <> 'consent' AND consent_purpose IS NULL)
        ),
    ADD CONSTRAINT processing_activity_legitimate_interest_valid
        CHECK (
            (lawful_basis = 'legitimate_interests' AND legitimate_interest_reference IS NOT NULL
                AND btrim(legitimate_interest_reference) <> ''
                AND char_length(btrim(legitimate_interest_reference)) <= 500)
            OR
            (lawful_basis <> 'legitimate_interests' AND legitimate_interest_reference IS NULL)
        );

CREATE TABLE processing_activity_revision (
    id uuid PRIMARY KEY,
    activity_id uuid NOT NULL REFERENCES processing_activity,
    revision_no integer NOT NULL CHECK (revision_no > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    snapshot jsonb NOT NULL CHECK (jsonb_typeof(snapshot) = 'object'),
    UNIQUE (activity_id, revision_no)
);

CREATE INDEX processing_activity_revision_history
    ON processing_activity_revision (activity_id, revision_no DESC);

COMMENT ON COLUMN retention_rule.data_type IS
    'Globally unique for the current single-company-per-Backbone-install model; revisit for multi-company hosting.';
COMMENT ON TABLE processing_activity_revision IS
    'Append-only snapshots of company-level processing register changes; app role has no UPDATE or DELETE grant.';
