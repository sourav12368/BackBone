CREATE TABLE team (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    name text NOT NULL UNIQUE,
    manager_id uuid REFERENCES person,
    archived boolean NOT NULL DEFAULT false
);

CREATE TABLE team_member (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    team_id uuid NOT NULL REFERENCES team,
    person_id uuid NOT NULL REFERENCES person,
    UNIQUE (team_id, person_id)
);

CREATE TABLE "group" (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    name text NOT NULL UNIQUE
);

CREATE TABLE group_member (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    group_id uuid NOT NULL REFERENCES "group",
    person_id uuid NOT NULL REFERENCES person,
    UNIQUE (group_id, person_id)
);

CREATE TABLE role_deny (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    role_id uuid NOT NULL REFERENCES role,
    capability text NOT NULL,
    UNIQUE (role_id, capability)
);

CREATE TABLE group_grant (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    group_id uuid NOT NULL REFERENCES "group",
    capability text NOT NULL,
    scope text NOT NULL CHECK (scope IN ('off','own','team','all')),
    UNIQUE (group_id, capability)
);

CREATE TABLE person_grant (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person,
    person_id uuid NOT NULL REFERENCES "person",
    capability text NOT NULL,
    scope text NOT NULL CHECK (scope IN ('off','own','team','all')),
    UNIQUE (person_id, capability)
);

CREATE VIEW active_team_member AS
SELECT m.team_id, m.person_id FROM team_member m
JOIN team t ON t.id=m.team_id WHERE NOT t.archived
UNION
SELECT id, manager_id FROM team WHERE NOT archived AND manager_id IS NOT NULL;

CREATE VIEW person_capability AS
SELECT pr.person_id, g.capability, g.scope FROM person_role pr
JOIN role_grant g ON g.role_id=pr.role_id
UNION ALL
SELECT pr.person_id, d.capability, 'off' FROM person_role pr
JOIN role_deny d ON d.role_id=pr.role_id
UNION ALL
SELECT gm.person_id, g.capability, g.scope FROM group_member gm
JOIN group_grant g ON g.group_id=gm.group_id
UNION ALL
SELECT person_id, capability, scope FROM person_grant;
