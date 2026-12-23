-- WhatsApp: settings, approved templates, contacts, and the conversation log (decision 0046).
-- A phone number is kept as a keyed hash for matching and as ciphertext for sending; only
-- the last four digits are readable, for the inbox.

CREATE TABLE whatsapp_setting (
    company_id uuid PRIMARY KEY REFERENCES company,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    phone_number_id text NOT NULL CHECK (phone_number_id ~ '^[0-9]{5,30}$'),
    business_account_id text NOT NULL CHECK (business_account_id ~ '^[0-9]{5,30}$'),
    -- Sealed with the install field key; only the worker opens it. Null until a token exists.
    token_sealed bytea,
    -- Keyed hash of the token Meta echoes when it checks the webhook address.
    verify_token_hash bytea CHECK (octet_length(verify_token_hash) = 32),
    -- The signed intake source that carries this company's webhook.
    intake_source_id uuid REFERENCES intake_source,
    mode text NOT NULL DEFAULT 'stand_in' CHECK (mode IN ('stand_in', 'live')),
    CONSTRAINT whatsapp_live_needs_token CHECK (mode = 'stand_in' OR token_sealed IS NOT NULL)
);

CREATE TABLE whatsapp_template (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    name text NOT NULL CHECK (name ~ '^[a-z0-9_]{1,100}$'),
    language text NOT NULL CHECK (language ~ '^[a-z]{2}(_[A-Z]{2})?$'),
    category text NOT NULL CHECK (category IN ('marketing', 'utility', 'authentication')),
    body text NOT NULL CHECK (char_length(body) BETWEEN 1 AND 1024),
    param_count smallint NOT NULL CHECK (param_count BETWEEN 0 AND 10),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
    UNIQUE (company_id, name, language)
);

CREATE TABLE whatsapp_contact (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    company_id uuid NOT NULL REFERENCES company,
    phone_hash bytea NOT NULL CHECK (octet_length(phone_hash) = 32),
    phone_sealed bytea NOT NULL CHECK (octet_length(phone_sealed) > 24),
    phone_tail text NOT NULL CHECK (phone_tail ~ '^[0-9]{1,4}$'),
    display_name text CHECK (display_name IS NULL OR char_length(display_name) BETWEEN 1 AND 120),
    -- Set when the number belongs to a member of staff (for owner digests).
    person_id uuid REFERENCES person,
    -- The lead this number was matched to, by id only; Leads owns the lead.
    lead_id uuid,
    last_inbound_at timestamptz,
    UNIQUE (company_id, phone_hash)
);
CREATE INDEX whatsapp_contact_recent ON whatsapp_contact (company_id, last_inbound_at DESC NULLS LAST);
CREATE INDEX whatsapp_contact_lead ON whatsapp_contact (company_id, lead_id) WHERE lead_id IS NOT NULL;

CREATE TABLE whatsapp_message (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    company_id uuid NOT NULL REFERENCES company,
    contact_id uuid NOT NULL REFERENCES whatsapp_contact,
    direction text NOT NULL CHECK (direction IN ('in', 'out')),
    kind text NOT NULL CHECK (kind IN ('text', 'template')),
    template_id uuid REFERENCES whatsapp_template,
    body text NOT NULL CHECK (char_length(body) BETWEEN 1 AND 4096),
    -- The values filled into a template's placeholders, in order.
    template_params jsonb NOT NULL DEFAULT '[]',
    -- Meta's message id: the key that ties status callbacks and repeat deliveries to a row.
    provider_id text CHECK (provider_id IS NULL OR char_length(provider_id) BETWEEN 1 AND 200),
    status text NOT NULL CHECK (status IN ('received', 'queued', 'sending', 'sent', 'delivered', 'read', 'failed')),
    -- A plain reason code for a failure, never a provider message.
    failure text CHECK (failure IS NULL OR failure ~ '^[a-z_.]{1,60}$'),
    attempts smallint NOT NULL DEFAULT 0,
    next_attempt timestamptz,
    lease_until timestamptz,
    CONSTRAINT whatsapp_message_template CHECK ((kind = 'template') = (template_id IS NOT NULL))
);
CREATE UNIQUE INDEX whatsapp_message_provider ON whatsapp_message (company_id, provider_id) WHERE provider_id IS NOT NULL;
CREATE INDEX whatsapp_message_thread ON whatsapp_message (contact_id, created_at);
CREATE INDEX whatsapp_message_queue ON whatsapp_message (next_attempt) WHERE status = 'queued';
