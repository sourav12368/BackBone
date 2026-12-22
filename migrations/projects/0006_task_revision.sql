ALTER TABLE projects_task
    ADD COLUMN revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 1);
