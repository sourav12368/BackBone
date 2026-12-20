#!/usr/bin/env bash
# Verify role_deny least-privilege grants in deploy/init-app.sh against a
# disposable local Unix-socket-only PostgreSQL 17 cluster.
set -euo pipefail
umask 077

repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"

for cmd in initdb pg_ctl psql; do
    command -v "$cmd" >/dev/null || {
        echo "Missing required PostgreSQL command: $cmd" >&2
        exit 1
    }
done

work=$(mktemp -d)
cleanup() {
    if [[ -d "$work/pgdata" ]]; then
        pg_ctl -D "$work/pgdata" -m immediate stop >/dev/null 2>&1 || true
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT

mkdir -p "$work/sock"
chmod 0700 "$work/sock"

initdb -D "$work/pgdata" -U postgres -A trust --encoding=UTF8 --locale=C >/dev/null
pg_ctl -D "$work/pgdata" -l "$work/pg.log" \
    -o "-c listen_addresses='' -c unix_socket_directories='$work/sock' -c unix_socket_permissions=0700" \
    -w start >/dev/null

export PGHOST="$work/sock"
export PGPORT=5432
APP_DB_PASSWORD=$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 32 || true)
test "${#APP_DB_PASSWORD}" -eq 32
export APP_DB_PASSWORD

while IFS= read -r migration; do
    psql -v ON_ERROR_STOP=1 --username postgres --dbname postgres -f "$migration" >/dev/null
done < <(LC_ALL=C printf '%s\n' migrations/core/*.sql | LC_ALL=C sort)

company_id="00000000-0000-4000-8000-000000000001"
person_id="00000000-0000-4000-8000-000000000002"
role_id="00000000-0000-4000-8000-000000000003"
deny_id_1="00000000-0000-4000-8000-000000000011"
deny_id_2="00000000-0000-4000-8000-000000000012"

psql -v ON_ERROR_STOP=1 --username postgres --dbname postgres >/dev/null <<SQL
INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
VALUES ('$company_id', '$person_id', 'Synthetic Org', 'UTC', 'GBP', 1, 'GB');

INSERT INTO person (id, created_by, company_id, name, email, status)
VALUES ('$person_id', '$person_id', '$company_id', 'Synthetic Staff', 'staff@example.invalid', 'active');

INSERT INTO role (id, created_by, name, superadmin)
VALUES ('$role_id', '$person_id', 'Staff', false);
SQL

run_app_sql() {
    psql -XAt -v ON_ERROR_STOP=1 --username app --dbname postgres -c "$1"
}

expect_app_denied() {
    local label=$1
    local sql=$2
    local err
    if err=$(psql -XAt -v ON_ERROR_STOP=1 --username app --dbname postgres -c "$sql" 2>&1); then
        echo "Expected permission denial for $label, but query succeeded" >&2
        exit 1
    fi
    if [[ "$err" != *"permission denied"* ]]; then
        echo "Expected permission denied for $label, got: $err" >&2
        exit 1
    fi
}

verify_role_deny_grants() {
    # Both directions of the role switch: restrict (INSERT ... ON CONFLICT DO NOTHING) and restore (DELETE).
    run_app_sql "INSERT INTO role_deny (id, created_by, role_id, capability)
                 VALUES ('$deny_id_1', '$person_id', '$role_id', 'leads.view')
                 ON CONFLICT (role_id, capability) DO NOTHING;" >/dev/null
    run_app_sql "INSERT INTO role_deny (id, created_by, role_id, capability)
                 VALUES ('$deny_id_2', '$person_id', '$role_id', 'leads.view')
                 ON CONFLICT (role_id, capability) DO NOTHING;" >/dev/null

    test "$(run_app_sql "SELECT capability FROM role_deny WHERE role_id = '$role_id';")" = "leads.view"

    run_app_sql "DELETE FROM role_deny WHERE role_id = '$role_id' AND capability = 'leads.view';" >/dev/null
    test "$(run_app_sql "SELECT count(*) FROM role_deny WHERE role_id = '$role_id';")" = "0"

    # Re-insert one row so UPDATE / TRUNCATE / forbidden column SELECT checks run against real data too.
    run_app_sql "INSERT INTO role_deny (id, created_by, role_id, capability)
                 VALUES ('$deny_id_1', '$person_id', '$role_id', 'leads.view');" >/dev/null

    expect_app_denied "INSERT created_at" \
        "INSERT INTO role_deny (id, created_by, role_id, capability, created_at) VALUES ('$deny_id_2', '$person_id', '$role_id', 'finance.view', now());"
    expect_app_denied "INSERT updated_at" \
        "INSERT INTO role_deny (id, created_by, role_id, capability, updated_at) VALUES ('$deny_id_2', '$person_id', '$role_id', 'finance.view', now());"
    expect_app_denied "SELECT id" "SELECT id FROM role_deny;"
    expect_app_denied "SELECT created_by" "SELECT created_by FROM role_deny;"
    expect_app_denied "SELECT updated_at" "SELECT updated_at FROM role_deny;"
    expect_app_denied "UPDATE" "UPDATE role_deny SET capability = 'finance.view' WHERE role_id = '$role_id';"
    expect_app_denied "TRUNCATE" "TRUNCATE role_deny;"

    run_app_sql "DELETE FROM role_deny WHERE role_id = '$role_id' AND capability = 'leads.view';" >/dev/null

    local privs
    privs=$(psql -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "
        SELECT
            has_table_privilege('app', 'role_deny', 'DELETE'),
            has_table_privilege('app', 'role_deny', 'UPDATE'),
            has_table_privilege('app', 'role_deny', 'TRUNCATE'),
            has_column_privilege('app', 'role_deny', 'id', 'INSERT'),
            has_column_privilege('app', 'role_deny', 'created_by', 'INSERT'),
            has_column_privilege('app', 'role_deny', 'role_id', 'INSERT'),
            has_column_privilege('app', 'role_deny', 'capability', 'INSERT'),
            has_column_privilege('app', 'role_deny', 'created_at', 'INSERT'),
            has_column_privilege('app', 'role_deny', 'updated_at', 'INSERT'),
            has_column_privilege('app', 'role_deny', 'role_id', 'SELECT'),
            has_column_privilege('app', 'role_deny', 'capability', 'SELECT'),
            has_column_privilege('app', 'role_deny', 'created_at', 'SELECT'),
            has_column_privilege('app', 'role_deny', 'id', 'SELECT'),
            has_column_privilege('app', 'role_deny', 'created_by', 'SELECT'),
            has_column_privilege('app', 'role_deny', 'updated_at', 'SELECT');
    ")
    test "$privs" = "t|f|f|t|t|t|t|f|f|t|t|t|f|f|f"
}

# Fresh install
bash deploy/init-app.sh >/dev/null
verify_role_deny_grants

# Repeated grants for upgrades must revoke broader privileges and stay idempotent
psql -v ON_ERROR_STOP=1 --username postgres --dbname postgres >/dev/null <<'SQL'
GRANT INSERT, UPDATE, TRUNCATE ON role_deny TO app;
SQL
bash deploy/init-app.sh >/dev/null
verify_role_deny_grants

echo "Verified least-privilege role_deny grants on fresh install and upgrade."
