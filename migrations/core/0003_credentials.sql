CREATE TABLE credential (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    person_id uuid NOT NULL UNIQUE REFERENCES person,
    password_hash text NOT NULL
);

CREATE TABLE totp (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    person_id uuid NOT NULL UNIQUE REFERENCES person,
    seed_enc bytea NOT NULL,
    last_totp_step bigint NOT NULL CHECK (last_totp_step >= 0)
);
