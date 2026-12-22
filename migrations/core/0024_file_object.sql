-- Private attachment bytes (decisions 0034 and 0038): core owns who a file belongs to, how
-- big it is and whether it may be served. A row is `reserved` while quota is held, then
-- `quarantined` once the bytes are staged, `ready` only after a clean scan and a no-replace
-- move, or `failed`. Rows are never deleted: retention is the owner's decision.
ALTER TABLE company
    ADD COLUMN file_quota_bytes bigint NOT NULL DEFAULT 1073741824 CHECK (file_quota_bytes >= 0);

CREATE TABLE file_object (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person (id),
    company_id uuid NOT NULL REFERENCES company (id),
    size_bytes bigint NOT NULL CHECK (size_bytes BETWEEN 1 AND 10485760),
    detected_type text CHECK (detected_type IN ('pdf', 'png', 'jpeg')),
    state text NOT NULL DEFAULT 'reserved'
        CHECK (state IN ('reserved', 'quarantined', 'ready', 'failed')),
    storage_key text UNIQUE CHECK (storage_key ~ '^[0-9a-f]{32,64}$'),
    ready_at timestamptz,
    CHECK ((state IN ('quarantined', 'ready')) = (storage_key IS NOT NULL)),
    CHECK ((state IN ('quarantined', 'ready')) = (detected_type IS NOT NULL)),
    CHECK ((state = 'ready') = (ready_at IS NOT NULL))
);

CREATE INDEX file_object_company_state ON file_object (company_id, state);
