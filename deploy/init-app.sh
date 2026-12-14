#!/usr/bin/env bash
(
  set -eu
  psql -v ON_ERROR_STOP=1 --username postgres --dbname postgres <<'SQL'
\getenv app_password APP_DB_PASSWORD
SELECT 'CREATE ROLE app LOGIN' WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname='app') \gexec
ALTER ROLE app PASSWORD :'app_password';
GRANT SELECT (id) ON company TO app;
GRANT SELECT ON person, session, role, person_role, role_grant, plugin_state TO app;
GRANT UPDATE (status, updated_at) ON person TO app;
GRANT DELETE ON session TO app;
GRANT INSERT ON event, audit_entry TO app;
SQL
)
