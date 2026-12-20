-- Durable per-subscriber event deliveries and idempotent receipts (ADR 0032).
-- Expand-only: nullable columns on `event` keep previous releases running.

ALTER TABLE event
    ADD COLUMN company_id uuid REFERENCES company,
    ADD COLUMN fanned_out_at timestamptz;

CREATE INDEX event_un_fanned
    ON event (company_id, created_at, id)
    WHERE fanned_out_at IS NULL;

CREATE FUNCTION event_set_company_id() RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public
AS $$
DECLARE
    candidate uuid;
BEGIN
    IF NEW.company_id IS NOT NULL THEN
        RETURN NEW;
    END IF;
    IF NEW.payload ? 'company_id'
       AND NEW.payload->>'company_id' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
        candidate := (NEW.payload->>'company_id')::uuid;
        SELECT c.id INTO NEW.company_id FROM company c WHERE c.id = candidate;
        IF NEW.company_id IS NOT NULL THEN
            RETURN NEW;
        END IF;
    END IF;
    SELECT p.company_id INTO NEW.company_id FROM person p WHERE p.id = NEW.created_by;
    IF NEW.company_id IS NOT NULL THEN
        RETURN NEW;
    END IF;
    SELECT p.company_id INTO NEW.company_id FROM person p WHERE p.id = NEW.subject;
    IF NEW.company_id IS NOT NULL THEN
        RETURN NEW;
    END IF;
    SELECT c.id INTO NEW.company_id FROM company c WHERE c.id = NEW.subject;
    RETURN NEW;
END;
$$;

CREATE TRIGGER event_company_id
    BEFORE INSERT ON event
    FOR EACH ROW EXECUTE FUNCTION event_set_company_id();

UPDATE event e
SET company_id = COALESCE(
    (
        SELECT c.id
        FROM company c
        WHERE e.payload ? 'company_id'
          AND e.payload->>'company_id' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
          AND c.id = (e.payload->>'company_id')::uuid
    ),
    (SELECT p.company_id FROM person p WHERE p.id = e.created_by),
    (SELECT p.company_id FROM person p WHERE p.id = e.subject),
    (SELECT c.id FROM company c WHERE c.id = e.subject)
)
WHERE e.company_id IS NULL;

CREATE TABLE event_delivery (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_by uuid NOT NULL,
    company_id uuid NOT NULL REFERENCES company,
    event_id uuid NOT NULL REFERENCES event,
    subscriber text NOT NULL CHECK (subscriber ~ '^[a-z0-9][a-z0-9_.:-]{0,63}$'),
    plugin text NOT NULL CHECK (plugin ~ '^[a-z][a-z0-9_]{0,63}$'),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'delivered', 'quarantined')),
    attempts smallint NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    lease_token uuid,
    lease_expires_at timestamptz,
    next_attempt_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    delivered_at timestamptz,
    quarantined_at timestamptz,
    error_code text CHECK (error_code IS NULL OR error_code ~ '^[a-z0-9_.:-]{1,64}$'),
    UNIQUE (event_id, subscriber),
    CHECK (
        (lease_token IS NULL AND lease_expires_at IS NULL) OR
        (lease_token IS NOT NULL AND lease_expires_at IS NOT NULL)
    ),
    CHECK (
        (status = 'pending' AND delivered_at IS NULL AND quarantined_at IS NULL) OR
        (status = 'delivered' AND delivered_at IS NOT NULL AND quarantined_at IS NULL AND lease_token IS NULL) OR
        (status = 'quarantined' AND quarantined_at IS NOT NULL AND delivered_at IS NULL AND lease_token IS NULL)
    )
);

CREATE INDEX event_delivery_claimable
    ON event_delivery (company_id, next_attempt_at, created_at, id)
    WHERE status = 'pending';

CREATE INDEX event_delivery_event
    ON event_delivery (event_id);

CREATE UNIQUE INDEX event_delivery_lease
    ON event_delivery (lease_token)
    WHERE lease_token IS NOT NULL;

CREATE TRIGGER event_delivery_no_delete
    BEFORE DELETE OR TRUNCATE ON event_delivery
    FOR EACH STATEMENT EXECUTE FUNCTION reject_audit_change();

CREATE TABLE event_receipt (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_by uuid NOT NULL,
    company_id uuid NOT NULL REFERENCES company,
    event_id uuid NOT NULL REFERENCES event,
    subscriber text NOT NULL CHECK (subscriber ~ '^[a-z0-9][a-z0-9_.:-]{0,63}$'),
    delivery_id uuid REFERENCES event_delivery,
    action text NOT NULL CHECK (action ~ '^[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$'),
    subject uuid NOT NULL,
    result jsonb NOT NULL DEFAULT '{}',
    UNIQUE (event_id, subscriber)
);

CREATE INDEX event_receipt_company
    ON event_receipt (company_id, created_at DESC, id DESC);

CREATE TRIGGER event_receipt_append_only
    BEFORE UPDATE OR DELETE OR TRUNCATE ON event_receipt
    FOR EACH STATEMENT EXECUTE FUNCTION reject_audit_change();

-- Allow a worker holding a valid, unexpired pending lease to read only that
-- delivery's event payload without granting SELECT (payload) on `event`.
CREATE FUNCTION event_delivery_payload(p_delivery_id uuid, p_lease_token uuid)
RETURNS jsonb
LANGUAGE sql
STABLE
SECURITY DEFINER
SET search_path = pg_catalog, public
AS $$
    SELECT e.payload
    FROM event_delivery d
    JOIN event e ON e.id = d.event_id
    WHERE d.id = p_delivery_id
      AND d.lease_token = p_lease_token
      AND d.status = 'pending'
      AND d.lease_expires_at > clock_timestamp();
$$;

REVOKE ALL ON FUNCTION event_delivery_payload(uuid, uuid) FROM PUBLIC;
