-- Marketing permission and suppression for leads and WhatsApp contacts.
--
-- This is deliberately not the staff `consent` table: leads are not `person`
-- rows and marketing to individuals is governed by PECR as well as UK GDPR.
-- See decision 0024. Nothing reads these tables until M4 builds the actions;
-- the application role gets no grants until then.

CREATE TABLE marketing_permission (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    contact_kind text NOT NULL CHECK (contact_kind IN ('lead', 'customer', 'whatsapp_contact')),
    contact_id uuid NOT NULL,
    entity_kind text NOT NULL CHECK (entity_kind IN ('individual', 'sole_trader', 'corporate')),
    channel text NOT NULL CHECK (channel IN ('email', 'sms', 'whatsapp', 'phone')),
    -- HMAC-SHA256 of the normalised identifier with the install field key:
    -- matching without storing or being able to enumerate the address/number.
    identifier_hash bytea NOT NULL CHECK (octet_length(identifier_hash) = 32),
    -- Ciphertext for the screen that shows what the person opted in with.
    identifier_enc bytea NOT NULL CHECK (octet_length(identifier_enc) > 24),
    basis text NOT NULL CHECK (basis IN ('consent', 'soft_opt_in', 'legitimate_interests')),
    source text NOT NULL CHECK (source ~ '^[a-z][a-z0-9_-]{0,63}$'),
    notice_version text NOT NULL CHECK (notice_version ~ '^[a-z0-9][a-z0-9._-]{0,31}$'),
    given_at timestamptz NOT NULL DEFAULT now(),
    withdrawn_at timestamptz,
    CONSTRAINT marketing_permission_withdrawn_after_given
        CHECK (withdrawn_at IS NULL OR withdrawn_at >= given_at),
    -- Soft opt-in is for existing customers only, and only for individuals and
    -- sole traders (PECR: corporate subscribers are outside the individual rules).
    -- Corporate marketing needs its own lawful basis and never uses soft opt-in.
    CONSTRAINT marketing_permission_basis_entity CHECK (
        (basis = 'consent')
        OR (basis = 'soft_opt_in'
            AND contact_kind = 'customer'
            AND entity_kind IN ('individual', 'sole_trader'))
        OR (basis = 'legitimate_interests' AND entity_kind = 'corporate')
    )
);

-- One live permission per contact, channel and identifier; history is kept by
-- withdrawing the old row rather than deleting it.
CREATE UNIQUE INDEX marketing_permission_active
    ON marketing_permission (company_id, contact_kind, contact_id, channel, identifier_hash)
    WHERE withdrawn_at IS NULL;
CREATE INDEX marketing_permission_lookup
    ON marketing_permission (company_id, channel, identifier_hash);

CREATE TABLE marketing_suppression (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    channel text NOT NULL CHECK (channel IN ('email', 'sms', 'whatsapp', 'phone')),
    -- Hash only: a suppression check must never need to decrypt, and the list
    -- must not become a second copy of every address that opted out.
    identifier_hash bytea NOT NULL CHECK (octet_length(identifier_hash) = 32),
    reason text NOT NULL CHECK (reason IN ('withdrawn', 'complaint', 'hard_bounce', 'manual')),
    source text NOT NULL CHECK (source ~ '^[a-z][a-z0-9_-]{0,63}$'),
    suppressed_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (company_id, channel, identifier_hash)
);
CREATE INDEX marketing_suppression_lookup
    ON marketing_suppression (company_id, channel, identifier_hash);

COMMENT ON TABLE marketing_permission IS
    'Per-channel marketing permission for leads, customers and WhatsApp contacts. Separate from staff consent (decision 0024).';
COMMENT ON TABLE marketing_suppression IS
    'Permanent per-company suppression list; checked before every marketing send. Rows are never deleted.';
COMMENT ON COLUMN marketing_permission.identifier_hash IS
    'HMAC-SHA256(field key, normalised identifier). Never store the identifier in clear.';
COMMENT ON COLUMN marketing_suppression.identifier_hash IS
    'HMAC-SHA256(field key, normalised identifier). Hash only: suppression checks never decrypt.';
