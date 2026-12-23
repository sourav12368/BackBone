-- A file linked to a staff profile (decisions 0034 and 0038). The bytes, their scan state and
-- the quota live in core's file_object; this row says whose document it is and what it is
-- called. Unlinking marks the row and never deletes it: removing a file is a retention decision.
CREATE TABLE people_document (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    company_id uuid NOT NULL REFERENCES company,
    person_id uuid NOT NULL REFERENCES person,
    file_id uuid NOT NULL UNIQUE REFERENCES file_object,
    kind text NOT NULL CHECK (kind IN ('contract', 'identity', 'certificate', 'other')),
    name text NOT NULL CHECK (name <> '' AND char_length(name) <= 120),
    unlinked_at timestamptz,
    unlinked_by uuid REFERENCES person,
    CHECK ((unlinked_at IS NULL) = (unlinked_by IS NULL))
);

CREATE INDEX people_document_person ON people_document (person_id);
