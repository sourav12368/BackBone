CREATE TABLE company (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    name text NOT NULL,
    locale text NOT NULL DEFAULT 'en-GB',
    timezone text NOT NULL,
    currency char(3) NOT NULL,
    week_start smallint NOT NULL CHECK (week_start BETWEEN 1 AND 7),
    country char(2) NOT NULL
);

CREATE TABLE person (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    company_id uuid NOT NULL REFERENCES company,
    name text NOT NULL,
    email text NOT NULL,
    status text NOT NULL CHECK (status IN ('active','invited','inactive')),
    locale text
);

CREATE TABLE role (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    name text NOT NULL UNIQUE,
    superadmin boolean NOT NULL DEFAULT false
);

CREATE TABLE person_role (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    person_id uuid NOT NULL REFERENCES person,
    role_id uuid NOT NULL REFERENCES role,
    UNIQUE (person_id, role_id)
);

CREATE TABLE role_grant (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    role_id uuid NOT NULL REFERENCES role,
    capability text NOT NULL,
    scope text NOT NULL CHECK (scope IN ('own','team','all')),
    UNIQUE (role_id, capability)
);

CREATE TABLE plugin_state (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    plugin text NOT NULL UNIQUE CHECK (plugin <> 'core'),
    enabled boolean NOT NULL
);

CREATE TABLE event (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    kind text NOT NULL,
    subject uuid NOT NULL,
    payload jsonb NOT NULL DEFAULT '{}',
    processed_at timestamptz,
    attempts integer NOT NULL DEFAULT 0,
    error text
);

CREATE TABLE audit_entry (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    actor uuid NOT NULL REFERENCES person,
    action text NOT NULL,
    subject uuid NOT NULL,
    before jsonb,
    after jsonb,
    at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX company_single_install ON company ((true));
CREATE UNIQUE INDEX person_email ON person (lower(email));
CREATE INDEX event_pending ON event (created_at) WHERE processed_at IS NULL;

CREATE FUNCTION reject_audit_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit.append_only';
END;
$$;

CREATE TRIGGER audit_append_only BEFORE UPDATE OR DELETE OR TRUNCATE
ON audit_entry FOR EACH STATEMENT EXECUTE FUNCTION reject_audit_change();
