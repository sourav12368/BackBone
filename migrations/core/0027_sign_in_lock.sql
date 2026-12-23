-- Persistent sign-in lockout (decision 0047). One row per known person: how many sign-ins
-- failed in the current window and, once there are too many, until when sign-in is refused.
-- It holds a person reference and counters only; no email, address or credential.
CREATE TABLE sign_in_lock (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    person_id uuid NOT NULL UNIQUE REFERENCES person,
    failures integer NOT NULL CHECK (failures >= 0),
    window_started_at timestamptz NOT NULL DEFAULT now(),
    locked_until timestamptz
);
