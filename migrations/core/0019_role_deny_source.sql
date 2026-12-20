ALTER TABLE role_deny
    ADD COLUMN source text NOT NULL DEFAULT 'grid'
    CHECK (source IN ('grid', 'owner_switch'));
