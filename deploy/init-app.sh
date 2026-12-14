#!/usr/bin/env bash
(
  set -eu
  psql -v ON_ERROR_STOP=1 --username postgres --dbname postgres <<'SQL'
\getenv app_password APP_DB_PASSWORD
SELECT 'CREATE ROLE app LOGIN' WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname='app') \gexec
ALTER ROLE app PASSWORD :'app_password';
GRANT SELECT (id, locale, timezone, currency, week_start) ON company TO app;
GRANT UPDATE (locale, timezone, currency, week_start, updated_at) ON company TO app;
GRANT SELECT ON person, session, role, person_role, role_grant, plugin_state TO app;
GRANT SELECT ON person_capability, active_team_member TO app;
GRANT INSERT, UPDATE (enabled, updated_at) ON plugin_state TO app;
GRANT UPDATE (status, updated_at) ON person TO app;
GRANT SELECT, INSERT, UPDATE, DELETE ON password_reset TO app;
GRANT UPDATE (password_hash, updated_at) ON credential TO app;
GRANT DELETE ON session TO app;
GRANT INSERT, UPDATE (updated_at) ON session TO app;
GRANT SELECT (person_id, password_hash) ON credential TO app;
GRANT SELECT (person_id, seed_enc, last_totp_step), UPDATE (last_totp_step, updated_at) ON totp TO app;
GRANT INSERT ON event, audit_entry TO app;
SQL
)
