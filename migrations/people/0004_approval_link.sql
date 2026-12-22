-- A single-use link that lets one named approver decide one leave request. Only the SHA-256
-- of the random token is stored, so a database dump cannot be turned into working links.
CREATE TABLE people_approval_link (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    request_id uuid NOT NULL REFERENCES people_leave_request,
    approver_id uuid NOT NULL REFERENCES person,
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    expires_at timestamptz NOT NULL,
    used_at timestamptz,
    used_by uuid REFERENCES person,
    CHECK ((used_at IS NULL) = (used_by IS NULL))
);

CREATE INDEX people_approval_link_request ON people_approval_link (request_id);
