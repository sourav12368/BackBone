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
    ADD CONSTRAINT processing_activity_transfer_valid
        CHECK (
            (transfer_details IS NULL AND transfer_safeguards IS NULL)
            OR
            (transfer_details IS NOT NULL AND transfer_safeguards IS NOT NULL
                AND btrim(transfer_details) <> '' AND char_length(btrim(transfer_details)) <= 1000
                AND btrim(transfer_safeguards) <> '' AND char_length(btrim(transfer_safeguards)) <= 1000)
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
                AND consent_purpose ~ '^[a-z][a-z0-9_]{0,63}$')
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


-- Existing installations receive the same starter register as a fresh install.
WITH defaults(data_type) AS (
    VALUES
        ('staff_accounts'),
        ('sessions'),
        ('password_reset_codes'),
        ('audit_log'),
        ('personal_data_exports'),
        ('consent_records'),
        ('erasure_records'),
        ('processing_register')
)
INSERT INTO retention_rule (id,created_by,data_type,retention_days,enabled)
SELECT gen_random_uuid(), owner.id, defaults.data_type, 36500, false
FROM company c
JOIN person owner ON owner.id = c.created_by
CROSS JOIN defaults
ON CONFLICT (data_type) DO NOTHING;

WITH defaults(
    data_type, name, purpose, lawful_basis, legitimate_interest_reference,
    data_subject_categories, personal_data_categories, recipient_categories,
    subprocessor_categories, retention_criteria, security_measures
) AS (
    VALUES
    (
        'staff_accounts',
        'Staff accounts and authentication',
        'Create and administer staff accounts and authenticate authorised users.',
        'legitimate_interests',
        'Initial legitimate-interests assessment required: secure account administration and access control.',
        ARRAY['employees','administrators']::text[],
        ARRAY['name','work email','role assignments','password hashes','authenticator seed']::text[],
        ARRAY['authorised company administrators','hosting provider']::text[],
        ARRAY['cloud hosting provider (identify legal entity and location)']::text[],
        'Retain while the account is active; review deactivation and any post-employment period. The linked placeholder rule is disabled and must be configured.',
        'Argon2id password hashing, encrypted TOTP seeds, secure session cookies, role-based access and append-only audit.'
    ),
    (
        'sessions',
        'Authenticated sessions',
        'Maintain authenticated sessions and protect access to the company workspace.',
        'legitimate_interests',
        'Initial legitimate-interests assessment required: maintain secure authenticated access.',
        ARRAY['employees','administrators']::text[],
        ARRAY['session token hashes','session creation and expiry timestamps']::text[],
        ARRAY['authorised security administrators','hosting provider']::text[],
        ARRAY['cloud hosting provider (identify legal entity and location)']::text[],
        'Sessions expire at their recorded expiry time; review the cleanup period. The linked placeholder rule is disabled and no scheduled deletion is active.',
        'Opaque token hashes, secure HTTP-only cookies, expiry checks and restricted database access.'
    ),
    (
        'password_reset_codes',
        'Password reset requests',
        'Issue and validate one-time password reset requests for account recovery.',
        'legitimate_interests',
        'Initial legitimate-interests assessment required: secure account recovery and prevention of account compromise.',
        ARRAY['employees','administrators']::text[],
        ARRAY['work email','one-time reset code hashes','request and expiry timestamps']::text[],
        ARRAY['account holder','authorised administrators','email delivery provider when configured']::text[],
        ARRAY['email delivery provider when configured','cloud hosting provider']::text[],
        'Reset material is short-lived and should be purged after expiry; review cleanup behaviour. The linked placeholder rule is disabled.',
        'Hashed one-time codes, expiry checks, rate limits and no plaintext reset-code storage.'
    ),
    (
        'audit_log',
        'Security and accountability audit log',
        'Record administrative and security-relevant actions for accountability and incident investigation.',
        'legitimate_interests',
        'Initial legitimate-interests assessment required: security monitoring, accountability and investigation.',
        ARRAY['employees','administrators','customers','leads']::text[],
        ARRAY['actor identifiers','action names','timestamps','limited action metadata']::text[],
        ARRAY['authorised company administrators','hosting provider']::text[],
        ARRAY['cloud hosting provider (identify legal entity and location)']::text[],
        'Set a documented security and legal retention period. Audit is append-only and is not deleted by retention jobs.',
        'Append-only audit records, least-privilege database grants and redaction of secrets and personal-data snapshots.'
    ),
    (
        'personal_data_exports',
        'Personal data access exports',
        'Compile a person''s personal data for a verified access request.',
        'legal_obligation',
        NULL,
        ARRAY['employees','customers','leads']::text[],
        ARRAY['personal data already held by the enabled Backbone features']::text[],
        ARRAY['verified data subject','authorised privacy contact']::text[],
        ARRAY[]::text[],
        'Export archives are generated in memory and are not retained by the application; document any separate request evidence retention.',
        'Permission-checked export, no-store response headers and exclusion of credentials, token hashes and raw audit snapshots.'
    ),
    (
        'consent_records',
        'Consent records and withdrawals',
        'Record purpose-specific consent and withdrawals and demonstrate the person''s choice.',
        'legal_obligation',
        NULL,
        ARRAY['employees','customers','leads']::text[],
        ARRAY['consent purpose','consent source','given and withdrawn timestamps']::text[],
        ARRAY['authorised privacy contact','authorised company administrators']::text[],
        ARRAY[]::text[],
        'Retain evidence for the approved accountability period; apply the documented erasure and anonymisation process where appropriate.',
        'Purpose and source validation, timestamped withdrawal, unique active consent per person and purpose, and restricted access.'
    ),
    (
        'erasure_records',
        'Personal data erasure requests',
        'Respond to erasure requests by anonymising personal records and revoking access where applicable.',
        'legal_obligation',
        NULL,
        ARRAY['employees','customers','leads']::text[],
        ARRAY['requesting person identifier','erasure action metadata','completion timestamp']::text[],
        ARRAY['authorised privacy contact','authorised company administrators']::text[],
        ARRAY[]::text[],
        'Retain only the minimum evidence needed to demonstrate completion; the linked placeholder rule is disabled.',
        'Permission-checked erasure, removal of credentials and memberships, anonymisation and append-only audit references.'
    ),
    (
        'processing_register',
        'Record of processing activities',
        'Maintain the company''s Article 30 record of processing activities and review its accuracy.',
        'legal_obligation',
        NULL,
        ARRAY['employees','administrators']::text[],
        ARRAY['privacy contact details','administrator identifiers in revision history']::text[],
        ARRAY['authorised company administrators','supervisory authority on request']::text[],
        ARRAY[]::text[],
        'Keep current and historical register revisions for the documented accountability period.',
        'All-scope administrative access, append-only revision snapshots, audit events and CSV export.'
    )
)
INSERT INTO processing_activity (
    id,created_by,company_id,data_type,name,purpose,lawful_basis,
    data_subject_categories,personal_data_categories,recipient_categories,
    retention_data_type,retention_criteria,security_measures,enabled,
    controller_name,controller_contact,privacy_contact,processing_role,
    subprocessor_categories,special_category_data,legitimate_interest_reference,
    next_review_at
)
SELECT
    gen_random_uuid(), owner.id, c.id, defaults.data_type, defaults.name,
    defaults.purpose, defaults.lawful_basis, defaults.data_subject_categories,
    defaults.personal_data_categories, defaults.recipient_categories,
    defaults.data_type, defaults.retention_criteria, defaults.security_measures, true,
    c.name, owner.email, owner.email, 'controller',
    defaults.subprocessor_categories, false, defaults.legitimate_interest_reference,
    CURRENT_DATE + 90
FROM company c
JOIN person owner ON owner.id = c.created_by
CROSS JOIN defaults
ON CONFLICT (company_id,data_type) DO NOTHING;

INSERT INTO processing_activity_revision (id,activity_id,revision_no,created_by,snapshot)
SELECT
    gen_random_uuid(),
    pa.id,
    1,
    pa.created_by,
    to_jsonb(pa) - ARRAY['id','created_at','updated_at','created_by','company_id']::text[]
FROM processing_activity pa
WHERE NOT EXISTS (
    SELECT 1 FROM processing_activity_revision revision
    WHERE revision.activity_id = pa.id
);
