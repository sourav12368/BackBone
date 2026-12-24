#!/usr/bin/env bash
# Verify role_deny least-privilege grants in deploy/init-app.sh against a
# disposable local Unix-socket-only PostgreSQL 17 cluster.
set -euo pipefail
umask 077

repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"

export LC_ALL=C
for var in $(compgen -e); do
    case "$var" in
        PG*|PSQLRC) unset "$var" ;;
    esac
done
export PSQLRC=/dev/null

for cmd in initdb pg_ctl psql; do
    command -v "$cmd" >/dev/null || {
        echo "Missing required PostgreSQL command: $cmd" >&2
        exit 1
    }
done
real_psql=$(command -v psql)

work=$(mktemp -d)
cleanup() {
    local pgdata_dir="${expected_pgdata:-$work/pgdata}"
    if [[ -d "$pgdata_dir" ]]; then
        pg_ctl -D "$pgdata_dir" -m immediate stop >/dev/null 2>&1 || true
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT

mkdir -p "$work/sock" "$work/pgdata" "$work/bin" "$work/home"
chmod 0700 "$work/sock" "$work/pgdata" "$work/bin" "$work/home"
export HOME="$work/home"
expected_pgdata=$(cd "$work/pgdata" && pwd -P)
expected_sock=$(cd "$work/sock" && pwd -P)

cat > "$work/bin/psql" <<EOF
#!/usr/bin/env bash
exec "$real_psql" -X "\$@"
EOF
chmod 0700 "$work/bin/psql"

initdb -D "$expected_pgdata" -U postgres -A trust --encoding=UTF8 --locale=C >/dev/null

pg_ctl -D "$expected_pgdata" -l "$work/pg.log" \
    -o "-c listen_addresses='' -c unix_socket_directories='$expected_sock' -c unix_socket_permissions=0700" \
    -w start >/dev/null

export PGHOST="$expected_sock"
export PGPORT=5432
export PGSSLMODE=disable

verify_disposable_connection() {
    local conn_info
    local expected_conn="$expected_pgdata||$expected_sock|t|t"
    conn_info=$("$real_psql" -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "
        SELECT
            current_setting('data_directory'),
            current_setting('listen_addresses'),
            current_setting('unix_socket_directories'),
            inet_server_addr() IS NULL,
            inet_server_port() IS NULL;
    ")
    if [[ "$conn_info" != "$expected_conn" ]]; then
        echo "Unexpected PostgreSQL connection target: $conn_info (expected $expected_conn)" >&2
        exit 1
    fi
}

verify_disposable_connection

APP_DB_PASSWORD=$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 32 || true)
test "${#APP_DB_PASSWORD}" -eq 32

while IFS= read -r migration; do
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -f "$migration" >/dev/null
done < <(LC_ALL=C printf '%s\n' migrations/core/*.sql | LC_ALL=C sort)

company_id="00000000-0000-4000-8000-000000000001"
person_id="00000000-0000-4000-8000-000000000002"
role_id="00000000-0000-4000-8000-000000000003"
deny_id_1="00000000-0000-4000-8000-000000000011"
deny_id_2="00000000-0000-4000-8000-000000000012"

"$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres >/dev/null <<SQL
INSERT INTO company (id, created_by, name, timezone, currency, week_start, country)
VALUES ('$company_id', '$person_id', 'Synthetic Org', 'UTC', 'GBP', 1, 'GB');

INSERT INTO person (id, created_by, company_id, name, email, status)
VALUES ('$person_id', '$person_id', '$company_id', 'Synthetic Staff', 'staff@example.invalid', 'active');

INSERT INTO role (id, created_by, name, superadmin)
VALUES ('$role_id', '$person_id', 'Staff', false);
SQL

run_init_app() {
    verify_disposable_connection
    env -i \
        PATH="$work/bin:$PATH" \
        HOME="$work/home" \
        LC_ALL=C \
        PSQLRC=/dev/null \
        PGHOST="$expected_sock" \
        PGPORT=5432 \
        PGSSLMODE=disable \
        APP_DB_PASSWORD="$APP_DB_PASSWORD" \
        bash deploy/init-app.sh >/dev/null
}

run_app_sql() {
    "$real_psql" -XAt -v ON_ERROR_STOP=1 --username app --dbname postgres -c "$1"
}

expect_app_denied() {
    local label=$1
    local sql=$2
    local err
    if err=$("$real_psql" -XAt -v ON_ERROR_STOP=1 --username app --dbname postgres -c "$sql" 2>&1); then
        echo "Expected permission denial for $label, but query succeeded" >&2
        exit 1
    fi
    if [[ "$err" != *"permission denied"* ]]; then
        echo "Expected permission denied for $label, got: $err" >&2
        exit 1
    fi
}

# Like expect_app_denied, but for a refusal by a trigger or CHECK rather than a missing grant.
expect_app_refused() {
    local label=$1
    local sql=$2
    local err
    if err=$("$real_psql" -XAt -v ON_ERROR_STOP=1 --username app --dbname postgres -c "$sql" 2>&1); then
        echo "Expected refusal for $label, but query succeeded" >&2
        exit 1
    fi
    if [[ "$err" != *"payroll run"* && "$err" != *"payroll export"* && "$err" != *"violates check constraint"* ]]; then
        echo "Expected a payroll guard to refuse $label, got: $err" >&2
        exit 1
    fi
}

# The statement must fail with an error that contains the given text.
expect_app_error() {
    local label=$1 text=$2 sql=$3 err
    if err=$("$real_psql" -XAt -v ON_ERROR_STOP=1 --username app --dbname postgres -c "$sql" 2>&1); then
        echo "Expected an error for $label, but the statement succeeded" >&2
        exit 1
    fi
    if [[ "$err" != *"$text"* ]]; then
        echo "Expected '$text' for $label, got: $err" >&2
        exit 1
    fi
}

verify_scheduler_grants() {
    local id="00000000-0000-4000-8000-0000000000d1" subject="00000000-0000-4000-8000-0000000000d2"
    run_app_sql "INSERT INTO scheduler_delegation (id, created_by, company_id, delegator, plugin, subject, revision, project_id, assignee_id)
                 VALUES ('$id', '$person_id', '$company_id', '$person_id', 'my_work', '$subject', 1, '$subject', '$person_id');" >/dev/null
    test "$(run_app_sql "SELECT revision FROM scheduler_delegation WHERE id = '$id' AND revoked_at IS NULL;")" = "1"
    run_app_sql "UPDATE scheduler_delegation SET revoked_at = clock_timestamp() WHERE id = '$id';" >/dev/null
    expect_app_denied "delegation DELETE" "DELETE FROM scheduler_delegation WHERE id = '$id';"
    expect_app_denied "delegation TRUNCATE" "TRUNCATE scheduler_delegation;"
    expect_app_denied "delegation UPDATE revision" "UPDATE scheduler_delegation SET revision = 2 WHERE id = '$id';"
    expect_app_denied "delegation UPDATE delegator" "UPDATE scheduler_delegation SET delegator = delegator WHERE id = '$id';"
    expect_app_denied "delegation INSERT revoked_at" \
        "INSERT INTO scheduler_delegation (id, created_by, company_id, delegator, plugin, subject, revision, project_id, assignee_id, revoked_at) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$person_id', 'my_work', '$subject', 1, '$subject', '$person_id', now());"
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM scheduler_delegation;" >/dev/null
}

verify_file_grants() {
    local id="00000000-0000-4000-8000-0000000000e1"
    run_app_sql "INSERT INTO file_object (id, created_by, company_id, size_bytes)
                 VALUES ('$id', '$person_id', '$company_id', 10);" >/dev/null
    test "$(run_app_sql "SELECT state FROM file_object WHERE id = '$id';")" = "reserved"
    run_app_sql "UPDATE file_object SET state = 'quarantined', detected_type = 'png', storage_key = repeat('a', 64) WHERE id = '$id';" >/dev/null
    test "$(run_app_sql "SELECT file_quota_bytes FROM company WHERE id = '$company_id';")" = "1073741824"
    expect_app_denied "file DELETE" "DELETE FROM file_object WHERE id = '$id';"
    expect_app_denied "file TRUNCATE" "TRUNCATE file_object;"
    expect_app_denied "file UPDATE size" "UPDATE file_object SET size_bytes = 5 WHERE id = '$id';"
    expect_app_denied "file UPDATE company" "UPDATE file_object SET company_id = company_id WHERE id = '$id';"
    expect_app_denied "file UPDATE created_by" "UPDATE file_object SET created_by = created_by WHERE id = '$id';"
    expect_app_denied "file INSERT state" \
        "INSERT INTO file_object (id, created_by, company_id, size_bytes, state) VALUES (gen_random_uuid(), '$person_id', '$company_id', 10, 'reserved');"
    expect_app_denied "quota UPDATE" "UPDATE company SET file_quota_bytes = 1 WHERE id = '$company_id';"
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM file_object;" >/dev/null
}

verify_sign_in_lock_grants() {
    run_app_sql "INSERT INTO sign_in_lock (id, created_by, person_id, failures)
                 VALUES (gen_random_uuid(), '$person_id', '$person_id', 1);" >/dev/null
    run_app_sql "UPDATE sign_in_lock SET failures = 10, locked_until = now() + interval '15 minutes', updated_at = now() WHERE person_id = '$person_id';" >/dev/null
    test "$(run_app_sql "SELECT failures FROM sign_in_lock WHERE person_id = '$person_id';")" = "10"
    expect_app_denied "lock UPDATE person" "UPDATE sign_in_lock SET person_id = person_id;"
    expect_app_denied "lock UPDATE created_by" "UPDATE sign_in_lock SET created_by = created_by;"
    expect_app_denied "lock TRUNCATE" "TRUNCATE sign_in_lock;"
    run_app_sql "DELETE FROM sign_in_lock WHERE person_id = '$person_id';" >/dev/null
}

verify_outbox_grants() {
    local id="00000000-0000-4000-8000-0000000000e1"
    run_app_sql "INSERT INTO outbox_message (id, created_by, company_id, recipient_id, template, payload_enc)
                 VALUES ('$id', '$person_id', '$company_id', '$person_id', 'approval_link', '\\x00');" >/dev/null
    run_app_sql "UPDATE outbox_message SET state = 'sent', sent_at = now(), payload_enc = '\\x', updated_at = now() WHERE id = '$id';" >/dev/null
    test "$(run_app_sql "SELECT state FROM outbox_message WHERE id = '$id';")" = "sent"
    expect_app_denied "outbox UPDATE recipient" "UPDATE outbox_message SET recipient_id = recipient_id;"
    expect_app_denied "outbox UPDATE template" "UPDATE outbox_message SET template = template;"
    expect_app_denied "outbox UPDATE company" "UPDATE outbox_message SET company_id = company_id;"
    expect_app_denied "outbox UPDATE created_by" "UPDATE outbox_message SET created_by = created_by;"
    expect_app_denied "outbox INSERT state" "INSERT INTO outbox_message (id, created_by, company_id, recipient_id, template, payload_enc, state) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$person_id', 'approval_link', '\\x00', 'sent');"
    expect_app_denied "outbox TRUNCATE" "TRUNCATE outbox_message;"
    run_app_sql "DELETE FROM outbox_message WHERE id = '$id';" >/dev/null
}

verify_staff_invitation_grants() {
    local msg_id="00000000-0000-4000-8000-0000000000f1"
    local invited_id="00000000-0000-4000-8000-0000000000f2"
    run_app_sql "INSERT INTO person (id, created_by, company_id, name, email, status)
                 VALUES ('$invited_id', '$person_id', '$company_id', 'Invited Test', 'invited-grant@example.invalid', 'invited');" >/dev/null
    run_app_sql "INSERT INTO outbox_message (id, created_by, company_id, recipient_id, template, payload_enc)
                 VALUES ('$msg_id', '$person_id', '$company_id', '$invited_id', 'staff_invitation', '\\x'::bytea);" >/dev/null
    run_app_sql "INSERT INTO staff_invitation (person_id, message_id, created_by)
                 VALUES ('$invited_id', '$msg_id', '$person_id');" >/dev/null
    run_app_sql "UPDATE staff_invitation SET proof = decode(repeat('ab', 32), 'hex'), seed_enc = '\\x01'::bytea, expires_at = clock_timestamp() + interval '15 minutes' WHERE person_id = '$invited_id';" >/dev/null
    test "$(run_app_sql "SELECT count(*) FROM staff_invitation WHERE person_id = '$invited_id';")" = "1"
    expect_app_denied "invitation UPDATE person" "UPDATE staff_invitation SET person_id = person_id;"
    expect_app_denied "invitation UPDATE message" "UPDATE staff_invitation SET message_id = message_id;"
    expect_app_denied "invitation UPDATE created_by" "UPDATE staff_invitation SET created_by = created_by;"
    expect_app_denied "invitation TRUNCATE" "TRUNCATE staff_invitation;"
    run_app_sql "INSERT INTO credential (id, created_by, person_id, password_hash)
                 VALUES (gen_random_uuid(), '$invited_id', '$invited_id', 'synthetic-hash');" >/dev/null
    run_app_sql "INSERT INTO totp (id, created_by, person_id, seed_enc, last_totp_step)
                 VALUES (gen_random_uuid(), '$invited_id', '$invited_id', '\\x01'::bytea, 1);" >/dev/null
    run_app_sql "DELETE FROM staff_invitation WHERE person_id = '$invited_id';" >/dev/null
    run_app_sql "DELETE FROM outbox_message WHERE id = '$msg_id';" >/dev/null
    run_app_sql "DELETE FROM credential WHERE person_id = '$invited_id';" >/dev/null
    run_app_sql "DELETE FROM totp WHERE person_id = '$invited_id';" >/dev/null
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM person WHERE id = '$invited_id';" >/dev/null
}

verify_role_deny_grants() {
    test "$(run_app_sql "SELECT inet_server_addr() IS NULL AND inet_server_port() IS NULL;")" = "t"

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
    privs=$("$real_psql" -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "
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

verify_finance_grants() {
    # Fresh ids every time: this check runs again after the upgrade round.
    local customer_id recurring_id
    customer_id=$(run_app_sql "SELECT gen_random_uuid();")
    recurring_id=$(run_app_sql "SELECT gen_random_uuid();")
    run_app_sql "INSERT INTO finance_customer (id, created_by, company_id, owner_id, name, country)
                 VALUES ('$customer_id', '$person_id', '$company_id', '$person_id', 'Acme ' || '$customer_id', 'GB');" >/dev/null
    run_app_sql "INSERT INTO finance_recurring (id, created_by, company_id, owner_id, customer_id, currency, frequency, next_run_on, anchor_day)
                 VALUES ('$recurring_id', '$person_id', '$company_id', '$person_id', '$customer_id', 'GBP', 'monthly', '2027-01-31', 31);" >/dev/null
    run_app_sql "INSERT INTO finance_recurring_line (id, created_by, recurring_id, position, description, quantity_milli, unit_price_minor, vat_bp)
                 VALUES (gen_random_uuid(), '$person_id', '$recurring_id', 0, 'Hosting', 1000, 1000, 2000);" >/dev/null
    run_app_sql "UPDATE finance_recurring SET next_run_on = '2027-02-28', active = false, updated_at = now() WHERE id = '$recurring_id';" >/dev/null
    test "$(run_app_sql "SELECT r.anchor_day FROM finance_recurring r WHERE r.id = '$recurring_id' FOR UPDATE OF r SKIP LOCKED;")" = "31"
    run_app_sql "DELETE FROM finance_recurring_line WHERE recurring_id = '$recurring_id';" >/dev/null
    expect_app_denied "recurring DELETE" "DELETE FROM finance_recurring WHERE id = '$recurring_id';"
    expect_app_denied "recurring TRUNCATE" "TRUNCATE finance_recurring;"
    expect_app_denied "recurring UPDATE owner" "UPDATE finance_recurring SET owner_id = owner_id WHERE id = '$recurring_id';"
    expect_app_denied "recurring UPDATE company" "UPDATE finance_recurring SET company_id = company_id WHERE id = '$recurring_id';"
    expect_app_denied "recurring INSERT created_at" \
        "INSERT INTO finance_recurring (id, created_by, company_id, owner_id, customer_id, currency, frequency, next_run_on, anchor_day, created_at) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$person_id', '$customer_id', 'GBP', 'monthly', '2027-01-31', 31, now());"
    expect_app_denied "recurring line UPDATE" "UPDATE finance_recurring_line SET description = description;"
    expect_app_denied "recurring line TRUNCATE" "TRUNCATE finance_recurring_line;"
    # Payment reminders: the email kind column, and the limit table the call counts.
    local invoice_id email_id
    invoice_id=$(run_app_sql "SELECT gen_random_uuid();")
    email_id=$(run_app_sql "SELECT gen_random_uuid();")
    run_app_sql "INSERT INTO finance_invoice (id, created_by, company_id, owner_id, customer_id, kind, currency, reverse_charge, net_minor, vat_minor, gross_minor)
                 VALUES ('$invoice_id', '$person_id', '$company_id', '$person_id', '$customer_id', 'invoice', 'GBP', false, 0, 0, 0);" >/dev/null
    run_app_sql "INSERT INTO finance_invoice_email (id, created_by, invoice_id, to_address, kind)
                 VALUES ('$email_id', '$person_id', '$invoice_id', 'client@example.invalid', 'reminder');" >/dev/null
    run_app_sql "INSERT INTO finance_reminder (id, created_by, invoice_id, key, email_id)
                 VALUES (gen_random_uuid(), '$person_id', '$invoice_id', gen_random_uuid(), '$email_id');" >/dev/null
    test "$(run_app_sql "SELECT count(*) FROM finance_reminder WHERE invoice_id = '$invoice_id';")" = "1"
    run_app_sql "UPDATE finance_invoice_email SET status = 'failed', attempts = 1, error_code = 'x' WHERE id = '$email_id';" >/dev/null
    expect_app_denied "email kind UPDATE" "UPDATE finance_invoice_email SET kind = 'invoice' WHERE id = '$email_id';"
    expect_app_denied "reminder UPDATE" "UPDATE finance_reminder SET invoice_id = invoice_id;"
    expect_app_error "reminder DELETE outside retention" "finance.retention_refused" "DELETE FROM finance_reminder;"
    expect_app_denied "retention history DELETE" "DELETE FROM finance_retention_run;"
    expect_app_denied "retention history UPDATE" "UPDATE finance_retention_run SET reason='changed';"
    test "$(run_app_sql "SELECT has_table_privilege('finance_retention_run','INSERT');")" = t
    local run_rec_id
    run_rec_id=$(run_app_sql "SELECT gen_random_uuid();")
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "INSERT INTO retention_rule (id, created_by, data_type, retention_days, in_force, enabled)
        VALUES (gen_random_uuid(), '$person_id', 'finance_drafts', 36500, false, false)
        ON CONFLICT (data_type) DO NOTHING;" >/dev/null
    run_app_sql "INSERT INTO finance_retention_run (id, created_by, company_id, data_type, cut_off, record_count, reason)
                 VALUES ('$run_rec_id', '$person_id', '$company_id', 'finance_drafts', current_date - 365, 0, 'Synthetic guard check');" >/dev/null
    expect_app_error "retention history invalid category" "finance_retention_run_data_type_check" \
        "INSERT INTO finance_retention_run (id, created_by, company_id, data_type, cut_off, record_count, reason)
         VALUES (gen_random_uuid(), '$person_id', '$company_id', 'sessions', current_date - 365, 0, 'Wrong category');"
    if "$real_psql" -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c \
        "UPDATE finance_retention_run SET reason = 'rewritten' WHERE id = '$run_rec_id';" >/dev/null 2>&1; then
        echo "Expected finance_retention_run_guard to block UPDATE" >&2
        exit 1
    fi
    if "$real_psql" -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c \
        "DELETE FROM finance_retention_run WHERE id = '$run_rec_id';" >/dev/null 2>&1; then
        echo "Expected finance_retention_run_guard to block DELETE" >&2
        exit 1
    fi
    expect_app_denied "reminder TRUNCATE" "TRUNCATE finance_reminder;"
    # Erasure: the customer's own columns and the email address may be cleared; nothing else.
    run_app_sql "UPDATE finance_customer SET name = 'Erased customer ' || left(id::text, 8), email = NULL, address = '', vat_number = NULL, erased_at = now(), updated_at = now() WHERE id = '$customer_id';" >/dev/null
    run_app_sql "UPDATE finance_invoice_email SET to_address = 'erased@erased.invalid' WHERE id = '$email_id';" >/dev/null
    expect_app_denied "customer UPDATE owner" "UPDATE finance_customer SET owner_id = owner_id WHERE id = '$customer_id';"
    expect_app_denied "email UPDATE invoice" "UPDATE finance_invoice_email SET invoice_id = invoice_id WHERE id = '$email_id';"
    expect_app_denied "reminder INSERT created_at" \
        "INSERT INTO finance_reminder (id, created_by, invoice_id, key, email_id, created_at) VALUES (gen_random_uuid(), '$person_id', '$invoice_id', gen_random_uuid(), '$email_id', now());"
}

verify_intake_grants() {
    local source_id="00000000-0000-4000-8000-000000000051"
    run_app_sql "INSERT INTO intake_source (id, created_by, company_id, plugin, kind, name, secret_sealed)
                 VALUES ('$source_id', '$person_id', '$company_id', 'leads', 'web_form', 'Website', '\\x00');" >/dev/null
    run_app_sql "UPDATE intake_source SET revoked_at = now(), updated_at = now() WHERE id = '$source_id';" >/dev/null
    run_app_sql "INSERT INTO intake_delivery (source_id, delivery_id) VALUES ('$source_id', 'sub-1');" >/dev/null
    expect_app_denied "source DELETE" "DELETE FROM intake_source WHERE id = '$source_id';"
    expect_app_denied "source TRUNCATE" "TRUNCATE intake_source;"
    expect_app_denied "source UPDATE secret" "UPDATE intake_source SET secret_sealed = '\\x01' WHERE id = '$source_id';"
    expect_app_denied "source UPDATE company" "UPDATE intake_source SET company_id = company_id WHERE id = '$source_id';"
    expect_app_denied "source INSERT revoked" \
        "INSERT INTO intake_source (id, created_by, company_id, plugin, kind, name, secret_sealed, revoked_at) VALUES (gen_random_uuid(), '$person_id', '$company_id', 'leads', 'web_form', 'x', '\\x00', now());"
    expect_app_denied "delivery UPDATE" "UPDATE intake_delivery SET delivery_id = 'x';"
    run_app_sql "DELETE FROM intake_delivery WHERE source_id = '$source_id';" >/dev/null
    expect_app_denied "delivery TRUNCATE" "TRUNCATE intake_delivery;"
    "$real_psql" -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres >/dev/null <<'SQL'
DO $$
BEGIN
    IF to_regclass('public.leads_intake_target') IS NOT NULL THEN
        DELETE FROM leads_intake_target;
    END IF;
    DELETE FROM intake_delivery;
    DELETE FROM intake_source;
END
$$;
SQL
}

verify_leads_grants() {
    local pipeline_id="00000000-0000-4000-8000-000000000041" stage_id="00000000-0000-4000-8000-000000000042"
    run_app_sql "INSERT INTO leads_pipeline (id, created_by, company_id, name)
                 VALUES ('$pipeline_id', '$person_id', '$company_id', 'Weddings');" >/dev/null
    run_app_sql "INSERT INTO leads_stage (id, created_by, pipeline_id, name, position, kind)
                 VALUES ('$stage_id', '$person_id', '$pipeline_id', 'New', 1, 'open');" >/dev/null
    run_app_sql "UPDATE leads_stage SET name = 'Enquiry', position = 1, updated_at = now() WHERE id = '$stage_id';" >/dev/null
    run_app_sql "UPDATE leads_pipeline SET name = 'Weddings 2027', last_assigned_to = '$person_id', updated_at = now() WHERE id = '$pipeline_id';" >/dev/null
    expect_app_denied "pipeline DELETE" "DELETE FROM leads_pipeline WHERE id = '$pipeline_id';"
    expect_app_denied "pipeline TRUNCATE" "TRUNCATE leads_pipeline;"
    expect_app_denied "pipeline UPDATE company" "UPDATE leads_pipeline SET company_id = company_id WHERE id = '$pipeline_id';"
    expect_app_denied "stage UPDATE pipeline" "UPDATE leads_stage SET pipeline_id = pipeline_id WHERE id = '$stage_id';"
    expect_app_denied "stage TRUNCATE" "TRUNCATE leads_stage;"
    local source_id="00000000-0000-4000-8000-000000000043" lead_id="00000000-0000-4000-8000-000000000044"
    run_app_sql "INSERT INTO leads_source (id, created_by, company_id, name) VALUES ('$source_id', '$person_id', '$company_id', 'Open day');" >/dev/null
    run_app_sql "UPDATE leads_source SET name = 'Open evening', updated_at = now() WHERE id = '$source_id';" >/dev/null
    run_app_sql "INSERT INTO leads_lead (id, created_by, company_id, pipeline_id, stage_id, source_id, owner_id, name, email, email_norm, next_follow_up_on)
                 VALUES ('$lead_id', '$person_id', '$company_id', '$pipeline_id', '$stage_id', '$source_id', '$person_id', 'Ann Example', 'Ann@Example.invalid', 'ann@example.invalid', '2027-01-15');" >/dev/null
    run_app_sql "UPDATE leads_lead SET status = 'won', next_follow_up_on = NULL, updated_at = now() WHERE id = '$lead_id';" >/dev/null
    expect_app_denied "lead INSERT merged" \
        "INSERT INTO leads_lead (id, created_by, company_id, pipeline_id, stage_id, owner_id, name, email_norm, status, merged_into) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$pipeline_id', '$stage_id', '$person_id', 'x', 'x@example.invalid', 'merged', '$lead_id');"
    expect_app_denied "lead DELETE" "DELETE FROM leads_lead WHERE id = '$lead_id';"
    expect_app_denied "lead TRUNCATE" "TRUNCATE leads_lead;"
    expect_app_denied "lead UPDATE company" "UPDATE leads_lead SET company_id = company_id WHERE id = '$lead_id';"
    expect_app_denied "lead UPDATE created_by" "UPDATE leads_lead SET created_by = created_by WHERE id = '$lead_id';"
    expect_app_denied "source DELETE" "DELETE FROM leads_source WHERE id = '$source_id';"
    expect_app_denied "source TRUNCATE" "TRUNCATE leads_source;"
    local other_id="00000000-0000-4000-8000-000000000045"
    run_app_sql "INSERT INTO leads_lead (id, created_by, company_id, pipeline_id, stage_id, owner_id, name, phone, phone_norm, next_follow_up_on)
                 VALUES ('$other_id', '$person_id', '$company_id', '$pipeline_id', '$stage_id', '$person_id', 'Bob Example', '020 7946 0018', '02079460018', '2027-01-15');" >/dev/null
    run_app_sql "INSERT INTO leads_duplicate (id, created_by, lead_id, other_id, matched_on)
                 VALUES (gen_random_uuid(), '$person_id', '$other_id', '$lead_id', 'email');" >/dev/null
    expect_app_denied "duplicate UPDATE" "UPDATE leads_duplicate SET matched_on = 'phone';"
    expect_app_denied "duplicate DELETE" "DELETE FROM leads_duplicate;"
    expect_app_denied "duplicate TRUNCATE" "TRUNCATE leads_duplicate;"
    run_app_sql "INSERT INTO leads_contact (id, created_by, lead_id, kind, note, happened_on)
                 VALUES (gen_random_uuid(), '$person_id', '$lead_id', 'call', 'Rang about the date', '2027-01-04');" >/dev/null
    expect_app_denied "contact UPDATE lead" "UPDATE leads_contact SET lead_id = lead_id;"
    expect_app_denied "contact UPDATE created_by" "UPDATE leads_contact SET created_by = created_by;"
    run_app_sql "UPDATE leads_contact SET note = 'Erased', erased_at = now();" >/dev/null
    run_app_sql "UPDATE leads_lead SET name = 'Erased lead', email = NULL, email_norm = NULL, erased_at = now() WHERE id = '$lead_id';" >/dev/null
    expect_app_denied "contact DELETE" "DELETE FROM leads_contact;"
    expect_app_denied "contact TRUNCATE" "TRUNCATE leads_contact;"
    local target_source="00000000-0000-4000-8000-000000000052"
    "$real_psql" -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "
        INSERT INTO intake_source (id, created_by, company_id, plugin, kind, name, secret_sealed)
        VALUES ('$target_source', '$person_id', '$company_id', 'leads', 'web_form', 'Target', '\\x00');" >/dev/null
    run_app_sql "INSERT INTO leads_intake_target (intake_source_id, created_by, pipeline_id) VALUES ('$target_source', '$person_id', '$pipeline_id');" >/dev/null
    run_app_sql "UPDATE leads_intake_target SET lead_source_id = '$source_id', updated_at = now() WHERE intake_source_id = '$target_source';" >/dev/null
    expect_app_denied "target DELETE" "DELETE FROM leads_intake_target;"
    expect_app_denied "target TRUNCATE" "TRUNCATE leads_intake_target;"
    expect_app_denied "target UPDATE source" "UPDATE leads_intake_target SET intake_source_id = intake_source_id;"
    # The check runs again after the upgrade path; start that run from empty tables.
    "$real_psql" -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "
        DELETE FROM leads_intake_target; DELETE FROM intake_source WHERE id = '$target_source'; DELETE FROM leads_contact; DELETE FROM leads_duplicate; DELETE FROM leads_lead; DELETE FROM leads_source; DELETE FROM leads_stage; DELETE FROM leads_pipeline;" >/dev/null
}

verify_projects_grants() {
    local project_id="00000000-0000-4000-8000-000000000031" member_id="00000000-0000-4000-8000-000000000032"
    run_app_sql "INSERT INTO projects_project (id, created_by, company_id, owner_id, name, starts_on)
                 VALUES ('$project_id', '$person_id', '$company_id', '$person_id', 'Spring launch', '2027-01-04');" >/dev/null
    run_app_sql "INSERT INTO projects_member (id, created_by, project_id, person_id)
                 VALUES ('$member_id', '$person_id', '$project_id', '$person_id');" >/dev/null
    run_app_sql "UPDATE projects_project SET name = 'Spring launch 2', ends_on = '2027-03-31', updated_at = now()
                 WHERE id = '$project_id';" >/dev/null
    test "$(run_app_sql "SELECT p.name FROM projects_project p WHERE p.id = '$project_id' FOR UPDATE OF p;")" = "Spring launch 2"
    run_app_sql "DELETE FROM projects_member WHERE project_id = '$project_id';" >/dev/null
    expect_app_denied "project DELETE" "DELETE FROM projects_project WHERE id = '$project_id';"
    expect_app_denied "project TRUNCATE" "TRUNCATE projects_project;"
    expect_app_denied "project UPDATE owner" "UPDATE projects_project SET owner_id = owner_id WHERE id = '$project_id';"
    expect_app_denied "project INSERT created_at" \
        "INSERT INTO projects_project (id, created_by, company_id, owner_id, name, created_at) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$person_id', 'x', now());"
    expect_app_denied "member UPDATE" "UPDATE projects_member SET person_id = person_id;"
    expect_app_denied "member TRUNCATE" "TRUNCATE projects_member;"
    local task_id="00000000-0000-4000-8000-000000000033"
    run_app_sql "INSERT INTO projects_task (id, created_by, project_id, assignee_id, title, due_on)
                 VALUES ('$task_id', '$person_id', '$project_id', '$person_id', 'Book the venue', '2027-01-15');" >/dev/null
    run_app_sql "UPDATE projects_task SET status = 'doing', title = 'Book two venues', revision = revision + 1, updated_at = now() WHERE id = '$task_id';" >/dev/null
    test "$(run_app_sql "SELECT status, revision FROM projects_task WHERE id = '$task_id' FOR UPDATE;")" = "doing|2"
    expect_app_denied "task DELETE" "DELETE FROM projects_task WHERE id = '$task_id';"
    expect_app_denied "task TRUNCATE" "TRUNCATE projects_task;"
    expect_app_denied "task UPDATE project" "UPDATE projects_task SET project_id = project_id WHERE id = '$task_id';"
    expect_app_denied "task INSERT status" \
        "INSERT INTO projects_task (id, created_by, project_id, assignee_id, title, due_on, status) VALUES (gen_random_uuid(), '$person_id', '$project_id', '$person_id', 'x', '2027-01-15', 'done');"
    expect_app_denied "task INSERT revision" \
        "INSERT INTO projects_task (id, created_by, project_id, assignee_id, title, due_on, revision) VALUES (gen_random_uuid(), '$person_id', '$project_id', '$person_id', 'x', '2027-01-15', 99);"
    local task_privs
    task_privs=$("$real_psql" -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "
        SELECT
            has_column_privilege('app', 'projects_task', 'revision', 'SELECT'),
            has_column_privilege('app', 'projects_task', 'revision', 'UPDATE'),
            has_column_privilege('app', 'projects_task', 'revision', 'INSERT');
    ")
    test "$task_privs" = "t|t|f"
    test "$(run_app_sql "SELECT count(*) FROM projects_task t JOIN person me ON me.id = '$person_id' JOIN company c ON c.id = me.company_id JOIN projects_project p ON p.id = t.project_id AND p.company_id = c.id WHERE t.due_on < (now() AT TIME ZONE c.timezone)::date + 3650;")" = "1"
    local item_id="00000000-0000-4000-8000-000000000034"
    run_app_sql "INSERT INTO projects_checklist_item (id, created_by, task_id, title)
                 VALUES ('$item_id', '$person_id', '$task_id', 'Call the hall');" >/dev/null
    run_app_sql "UPDATE projects_checklist_item SET done_at = now(), done_by = '$person_id', updated_at = now() WHERE id = '$item_id';" >/dev/null
    test "$(run_app_sql "SELECT done_by FROM projects_checklist_item WHERE id = '$item_id' FOR UPDATE;")" = "$person_id"
    expect_app_denied "item DELETE" "DELETE FROM projects_checklist_item WHERE id = '$item_id';"
    expect_app_denied "item UPDATE title" "UPDATE projects_checklist_item SET title = 'x' WHERE id = '$item_id';"
    run_app_sql "INSERT INTO projects_comment (id, created_by, task_id, body)
                 VALUES ('00000000-0000-4000-8000-000000000035', '$person_id', '$task_id', 'Venue says Friday works.');" >/dev/null
    test "$(run_app_sql "SELECT body FROM projects_comment WHERE task_id = '$task_id';")" = "Venue says Friday works."
    expect_app_denied "comment UPDATE" "UPDATE projects_comment SET body = 'x';"
    expect_app_denied "comment DELETE" "DELETE FROM projects_comment;"
    run_app_sql "INSERT INTO projects_time_log (id, created_by, task_id, person_id, worked_on, minutes)
                 VALUES ('00000000-0000-4000-8000-000000000036', '$person_id', '$task_id', '$person_id', '2027-01-04', 90);" >/dev/null
    test "$(run_app_sql "SELECT COALESCE(sum(minutes),0) FROM projects_time_log WHERE person_id = '$person_id';")" = "90"
    expect_app_denied "time log UPDATE" "UPDATE projects_time_log SET minutes = 1;"
    expect_app_denied "time log DELETE" "DELETE FROM projects_time_log;"
    local file_id="00000000-0000-4000-8000-0000000000e2" attachment_id="00000000-0000-4000-8000-000000000037"
    run_app_sql "INSERT INTO file_object (id, created_by, company_id, size_bytes)
                 VALUES ('$file_id', '$person_id', '$company_id', 10);" >/dev/null
    run_app_sql "INSERT INTO projects_attachment (id, created_by, task_id, file_id, name)
                 VALUES ('$attachment_id', '$person_id', '$task_id', '$file_id', 'plan.pdf');" >/dev/null
    run_app_sql "UPDATE projects_attachment SET unlinked_at = now(), unlinked_by = '$person_id' WHERE id = '$attachment_id';" >/dev/null
    test "$(run_app_sql "SELECT name FROM projects_attachment WHERE task_id = '$task_id' AND unlinked_by = '$person_id';")" = "plan.pdf"
    expect_app_denied "attachment DELETE" "DELETE FROM projects_attachment;"
    expect_app_denied "attachment TRUNCATE" "TRUNCATE projects_attachment;"
    expect_app_denied "attachment UPDATE file" "UPDATE projects_attachment SET file_id = file_id WHERE id = '$attachment_id';"
    expect_app_denied "attachment UPDATE name" "UPDATE projects_attachment SET name = 'x' WHERE id = '$attachment_id';"
    expect_app_denied "attachment UPDATE task" "UPDATE projects_attachment SET task_id = task_id WHERE id = '$attachment_id';"
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM projects_attachment; DELETE FROM file_object WHERE id = '$file_id';" >/dev/null
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM projects_time_log; DELETE FROM projects_comment; DELETE FROM projects_checklist_item; DELETE FROM projects_task; DELETE FROM projects_member; DELETE FROM projects_project;" >/dev/null
}

verify_people_grants() {
    # Row-level security (decision 0048): the app role sees only the company named here.
    export PGOPTIONS="-c app.company=$company_id"
    local emp="00000000-0000-4000-8000-000000000061" att="00000000-0000-4000-8000-000000000062"
    local lt="00000000-0000-4000-8000-000000000063" hol="00000000-0000-4000-8000-000000000064"
    local bal="00000000-0000-4000-8000-000000000065" req="00000000-0000-4000-8000-000000000066"
    local link="00000000-0000-4000-8000-000000000067" doc="00000000-0000-4000-8000-000000000068"
    local file="00000000-0000-4000-8000-000000000069"
    run_app_sql "INSERT INTO people_employee (id, created_by, company_id, person_id, job_title, start_date)
                 VALUES ('$emp', '$person_id', '$company_id', '$person_id', 'Clerk', '2027-01-04');" >/dev/null
    run_app_sql "UPDATE people_employee SET job_title = 'Senior clerk', id_number_enc = decode('00', 'hex'), updated_at = now() WHERE id = '$emp';" >/dev/null
    test "$(run_app_sql "SELECT job_title FROM people_employee WHERE id = '$emp' FOR UPDATE;")" = "Senior clerk"
    expect_app_denied "employee DELETE" "DELETE FROM people_employee WHERE id = '$emp';"
    expect_app_denied "employee TRUNCATE" "TRUNCATE people_employee;"
    expect_app_denied "employee UPDATE person" "UPDATE people_employee SET person_id = person_id WHERE id = '$emp';"
    expect_app_denied "employee UPDATE company" "UPDATE people_employee SET company_id = company_id WHERE id = '$emp';"
    expect_app_denied "employee INSERT identity" \
        "INSERT INTO people_employee (id, created_by, company_id, person_id, job_title, start_date, id_number_enc) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$person_id', 'x', '2027-01-04', decode('00', 'hex'));"
    run_app_sql "INSERT INTO people_attendance (id, created_by, company_id, person_id, work_date, checked_in_at)
                 VALUES ('$att', '$person_id', '$company_id', '$person_id', '2027-01-04', now());" >/dev/null
    run_app_sql "UPDATE people_attendance SET checked_out_at = now() WHERE id = '$att';" >/dev/null
    expect_app_denied "attendance UPDATE check-in" "UPDATE people_attendance SET checked_in_at = now() WHERE id = '$att';"
    expect_app_denied "attendance DELETE" "DELETE FROM people_attendance WHERE id = '$att';"
    expect_app_denied "attendance TRUNCATE" "TRUNCATE people_attendance;"
    run_app_sql "INSERT INTO people_leave_type (id, created_by, company_id, name, paid, default_days)
                 VALUES ('$lt', '$person_id', '$company_id', 'Annual', true, 25);" >/dev/null
    run_app_sql "UPDATE people_leave_type SET name = 'Annual leave', default_days = 20, updated_at = now() WHERE id = '$lt';" >/dev/null
    expect_app_denied "leave type DELETE" "DELETE FROM people_leave_type WHERE id = '$lt';"
    expect_app_denied "leave type UPDATE company" "UPDATE people_leave_type SET company_id = company_id WHERE id = '$lt';"
    run_app_sql "INSERT INTO people_holiday (id, created_by, company_id, country, on_date, name)
                 VALUES ('$hol', '$person_id', '$company_id', 'GB', '2027-01-06', 'Midweek Day');" >/dev/null
    expect_app_denied "holiday UPDATE" "UPDATE people_holiday SET name = 'x' WHERE id = '$hol';"
    expect_app_denied "holiday TRUNCATE" "TRUNCATE people_holiday;"
    run_app_sql "INSERT INTO people_leave_balance (id, created_by, company_id, person_id, leave_type_id, year, allowance_days)
                 VALUES ('$bal', '$person_id', '$company_id', '$person_id', '$lt', 2027, 10);" >/dev/null
    run_app_sql "UPDATE people_leave_balance SET allowance_days = 12, updated_at = now() WHERE id = '$bal';" >/dev/null
    expect_app_denied "balance DELETE" "DELETE FROM people_leave_balance WHERE id = '$bal';"
    expect_app_denied "balance UPDATE person" "UPDATE people_leave_balance SET person_id = person_id WHERE id = '$bal';"
    run_app_sql "INSERT INTO people_leave_request (id, created_by, company_id, person_id, leave_type_id, starts_on, ends_on, days)
                 VALUES ('$req', '$person_id', '$company_id', '$person_id', '$lt', '2027-01-04', '2027-01-08', 4);" >/dev/null
    expect_app_denied "request INSERT status" \
        "INSERT INTO people_leave_request (id, created_by, company_id, person_id, leave_type_id, starts_on, ends_on, days, status) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$person_id', '$lt', '2027-02-01', '2027-02-01', 1, 'approved');"
    run_app_sql "UPDATE people_leave_request SET status = 'approved', decided_by = '$person_id', decided_at = now(), updated_at = now() WHERE id = '$req';" >/dev/null
    expect_app_denied "request UPDATE days" "UPDATE people_leave_request SET days = 1 WHERE id = '$req';"
    expect_app_denied "request DELETE" "DELETE FROM people_leave_request WHERE id = '$req';"
    run_app_sql "INSERT INTO people_approval_link (id, created_by, company_id, request_id, approver_id, token_hash, expires_at)
                 VALUES ('$link', '$person_id', '$company_id', '$req', '$person_id', decode(repeat('ab', 32), 'hex'), now() + interval '1 day');" >/dev/null
    test "$(run_app_sql "WITH spent AS (UPDATE people_approval_link SET used_at = now(), used_by = '$person_id' WHERE token_hash = decode(repeat('ab', 32), 'hex') AND used_at IS NULL AND expires_at > now() RETURNING request_id) SELECT request_id FROM spent;")" = "$req"
    expect_app_denied "link UPDATE token" "UPDATE people_approval_link SET token_hash = token_hash WHERE id = '$link';"
    expect_app_denied "link UPDATE expiry" "UPDATE people_approval_link SET expires_at = now() + interval '9 days' WHERE id = '$link';"
    expect_app_denied "link DELETE" "DELETE FROM people_approval_link WHERE id = '$link';"
    run_app_sql "INSERT INTO file_object (id, created_by, company_id, size_bytes)
                 VALUES ('$file', '$person_id', '$company_id', 10);" >/dev/null
    run_app_sql "INSERT INTO people_document (id, created_by, company_id, person_id, file_id, kind, name)
                 VALUES ('$doc', '$person_id', '$company_id', '$person_id', '$file', 'contract', 'contract.pdf');" >/dev/null
    run_app_sql "UPDATE people_document SET unlinked_at = now(), unlinked_by = '$person_id' WHERE id = '$doc';" >/dev/null
    expect_app_denied "document UPDATE name" "UPDATE people_document SET name = 'x' WHERE id = '$doc';"
    expect_app_denied "document DELETE" "DELETE FROM people_document WHERE id = '$doc';"
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM people_document; DELETE FROM file_object WHERE id = '$file'; DELETE FROM people_approval_link; DELETE FROM people_leave_request; DELETE FROM people_leave_balance; DELETE FROM people_holiday; DELETE FROM people_leave_type; DELETE FROM people_attendance; DELETE FROM people_employee;" >/dev/null
    unset PGOPTIONS
}

# Put the payroll retention rules in force at 20 years, or back out of force at the seeded
# 100 years, as the install's administrator would through core.retention_save.
set_payroll_retention() {
    local state=$1 days=36500
    [[ "$state" == true ]] && days=7300
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "INSERT INTO retention_rule (id, created_by, data_type, retention_days, in_force, enabled)
        SELECT gen_random_uuid(), '$person_id', t, $days, $state, $state FROM unnest(ARRAY['payroll_runs', 'payroll_exports']) AS t
        ON CONFLICT (data_type) DO UPDATE SET retention_days = $days, in_force = $state, enabled = $state;" >/dev/null
}

verify_payroll_grants() {
    # Row-level security (decision 0048): the app role sees only the company named here.
    export PGOPTIONS="-c app.company=$company_id"
    local item="00000000-0000-4000-8000-000000000071" sal="00000000-0000-4000-8000-000000000072"
    local run="00000000-0000-4000-8000-000000000073" inp="00000000-0000-4000-8000-000000000074"
    local line="00000000-0000-4000-8000-000000000075" exp="00000000-0000-4000-8000-000000000076"
    local run2="00000000-0000-4000-8000-000000000077"
    run_app_sql "INSERT INTO payroll_pay_item (id, created_by, company_id, name, label, kind, formula, position)
                 VALUES ('$item', '$person_id', '$company_id', 'base', 'Base pay', 'earning', 'salary', 1);" >/dev/null
    run_app_sql "UPDATE payroll_pay_item SET label = 'Basic pay', formula = 'salary * 1', active = true, updated_at = now() WHERE id = '$item';" >/dev/null
    expect_app_denied "pay item DELETE" "DELETE FROM payroll_pay_item WHERE id = '$item';"
    expect_app_denied "pay item UPDATE name" "UPDATE payroll_pay_item SET name = 'x' WHERE id = '$item';"
    expect_app_denied "pay item UPDATE company" "UPDATE payroll_pay_item SET company_id = company_id WHERE id = '$item';"
    run_app_sql "INSERT INTO payroll_salary (id, created_by, company_id, person_id, salary_enc)
                 VALUES ('$sal', '$person_id', '$company_id', '$person_id', decode('00', 'hex'));" >/dev/null
    run_app_sql "UPDATE payroll_salary SET salary_enc = decode('01', 'hex'), bank_account_enc = decode('02', 'hex'), updated_at = now() WHERE id = '$sal';" >/dev/null
    expect_app_denied "salary DELETE" "DELETE FROM payroll_salary WHERE id = '$sal';"
    expect_app_denied "salary TRUNCATE" "TRUNCATE payroll_salary;"
    expect_app_denied "salary UPDATE person" "UPDATE payroll_salary SET person_id = person_id WHERE id = '$sal';"
    run_app_sql "INSERT INTO payroll_run (id, created_by, company_id, period, preparers)
                 VALUES ('$run', '$person_id', '$company_id', '2027-01', ARRAY['$person_id']::uuid[]);" >/dev/null
    expect_app_denied "run INSERT status" \
        "INSERT INTO payroll_run (id, created_by, company_id, period, preparers, status) VALUES (gen_random_uuid(), '$person_id', '$company_id', '2027-02', ARRAY['$person_id']::uuid[], 'locked');"
    expect_app_denied "run UPDATE period" "UPDATE payroll_run SET period = '2027-03' WHERE id = '$run';"
    # DELETE is granted for retention erasure, but the triggers refuse every delete until the
    # payroll_runs period is in force and the run is older than it: not even a draft goes.
    expect_app_refused "run DELETE" "DELETE FROM payroll_run WHERE id = '$run';"
    expect_app_denied "run TRUNCATE" "TRUNCATE payroll_run;"
    run_app_sql "INSERT INTO payroll_run_input (id, created_by, company_id, run_id, person_id, name, value)
                 VALUES ('$inp', '$person_id', '$company_id', '$run', '$person_id', 'overtime_hours', 4);" >/dev/null
    run_app_sql "UPDATE payroll_run_input SET value = 5, updated_at = now() WHERE id = '$inp';" >/dev/null
    expect_app_refused "input DELETE" "DELETE FROM payroll_run_input WHERE id = '$inp';"
    expect_app_denied "input UPDATE name" "UPDATE payroll_run_input SET name = 'x' WHERE id = '$inp';"
    run_app_sql "INSERT INTO payroll_run_line (id, created_by, company_id, run_id, person_id, revision, workings_enc)
                 VALUES ('$line', '$person_id', '$company_id', '$run', '$person_id', 1, decode('00', 'hex'));" >/dev/null
    expect_app_denied "line UPDATE" "UPDATE payroll_run_line SET workings_enc = decode('01', 'hex') WHERE id = '$line';"
    expect_app_refused "line DELETE" "DELETE FROM payroll_run_line WHERE id = '$line';"
    expect_app_denied "line TRUNCATE" "TRUNCATE payroll_run_line;"
    # The approver must differ from the preparers, and a run only moves forward.
    expect_app_refused "run skip review" "UPDATE payroll_run SET status = 'approved' WHERE id = '$run';"
    run_app_sql "UPDATE payroll_run SET status = 'review', updated_at = now() WHERE id = '$run';" >/dev/null
    expect_app_refused "run approve by preparer" \
        "UPDATE payroll_run SET status = 'approved', approved_by = '$person_id' WHERE id = '$run';"
    expect_app_refused "input change in review" "UPDATE payroll_run_input SET value = 6 WHERE id = '$inp';"
    expect_app_refused "line INSERT in review" \
        "INSERT INTO payroll_run_line (id, created_by, company_id, run_id, person_id, revision, workings_enc) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$run', '$person_id', 2, decode('00', 'hex'));"
    # A second person approves and locks; after that the database refuses every change.
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "UPDATE payroll_run SET status = 'approved', approved_by = '$person_id' WHERE id = '$run';" >/dev/null 2>&1 \
        && { echo "CHECK payroll_run_approver should have refused the preparer" >&2; exit 1; }
    local approver="00000000-0000-4000-8000-000000000078"
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "INSERT INTO person (id, company_id, created_by, name, email, status) VALUES ('$approver', '$company_id', '$person_id', 'Approver', 'approver@example.invalid', 'active');" >/dev/null
    run_app_sql "UPDATE payroll_run SET status = 'approved', approved_by = '$approver', approved_at = now() WHERE id = '$run';" >/dev/null
    run_app_sql "UPDATE payroll_run SET status = 'locked', locked_by = '$approver', locked_at = now() WHERE id = '$run';" >/dev/null
    expect_app_refused "locked run UPDATE" "UPDATE payroll_run SET line_count = 9 WHERE id = '$run';"
    expect_app_refused "locked run UPDATE status" "UPDATE payroll_run SET status = 'draft' WHERE id = '$run';"
    expect_app_refused "locked input UPDATE" "UPDATE payroll_run_input SET value = 7 WHERE id = '$inp';"
    expect_app_refused "locked input INSERT" \
        "INSERT INTO payroll_run_input (id, created_by, company_id, run_id, person_id, name, value) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$run', '$person_id', 'late', 1);"
    expect_app_refused "locked line INSERT" \
        "INSERT INTO payroll_run_line (id, created_by, company_id, run_id, person_id, revision, workings_enc) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$run', '$person_id', 3, decode('00', 'hex'));"
    # Even the database owner cannot change a locked run through ordinary statements.
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "UPDATE payroll_run SET line_count = 9 WHERE id = '$run';" >/dev/null 2>&1 \
        && { echo "CHECK locked payroll run was changed by the owner" >&2; exit 1; }
    run_app_sql "INSERT INTO payroll_export (id, created_by, company_id, run_id, format, row_count)
                 VALUES ('$exp', '$person_id', '$company_id', '$run', 'provider_csv', 1);" >/dev/null
    expect_app_denied "export UPDATE" "UPDATE payroll_export SET row_count = 2 WHERE id = '$exp';"
    expect_app_refused "export DELETE" "DELETE FROM payroll_export WHERE id = '$exp';"
    expect_app_denied "erasure record UPDATE" "UPDATE payroll_retention_erasure SET reason = 'x';"
    expect_app_denied "erasure record DELETE" "DELETE FROM payroll_retention_erasure;"

    # Retention erasure (decision 0049). Before a period is in force the app can delete
    # nothing, and the error says why. The rules start out of force (or absent).
    expect_app_error "locked run DELETE before in force" "is locked and the payroll_runs retention period is not in force" \
        "DELETE FROM payroll_run WHERE id = '$run';"
    expect_app_error "line DELETE before in force" "removed only with a locked run" \
        "DELETE FROM payroll_run_line WHERE id = '$line';"
    expect_app_error "input DELETE before in force" "removed only with a locked run" \
        "DELETE FROM payroll_run_input WHERE id = '$inp';"
    expect_app_error "export DELETE before in force" "removed only after their retention period" \
        "DELETE FROM payroll_export WHERE id = '$exp';"
    # An old locked run with a line, an input and an export, seeded around the guards as the
    # owner (a restore would do the same).
    local oldrun="00000000-0000-4000-8000-000000000079"
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres >/dev/null <<SQL
SET session_replication_role = replica;
INSERT INTO payroll_run (id, created_by, company_id, period, status, preparers, approved_by, approved_at, locked_by, locked_at)
    VALUES ('$oldrun', '$person_id', '$company_id', '2000-01', 'locked', ARRAY['$person_id']::uuid[], '$approver', now(), '$approver', now());
INSERT INTO payroll_run_line (id, created_by, company_id, run_id, person_id, revision, workings_enc)
    VALUES (gen_random_uuid(), '$person_id', '$company_id', '$oldrun', '$person_id', 1, decode('00', 'hex'));
INSERT INTO payroll_run_input (id, created_by, company_id, run_id, person_id, name, value)
    VALUES (gen_random_uuid(), '$person_id', '$company_id', '$oldrun', '$person_id', 'old', 1);
INSERT INTO payroll_export (id, created_by, company_id, run_id, format, row_count, created_at)
    VALUES (gen_random_uuid(), '$person_id', '$company_id', '$oldrun', 'provider_csv', 1, '2000-02-01');
SQL
    expect_app_error "old run DELETE before in force" "is locked and the payroll_runs retention period is not in force" \
        "DELETE FROM payroll_run WHERE id = '$oldrun';"
    set_payroll_retention true
    # In force (20 years): the run from 2027 is too new, the run from 2000 is old enough.
    expect_app_error "new run DELETE in force" "is locked and is not older than the retention period" \
        "DELETE FROM payroll_run WHERE id = '$run';"
    expect_app_error "new line DELETE in force" "removed only with a locked run" \
        "DELETE FROM payroll_run_line WHERE id = '$line';"
    expect_app_error "new export DELETE in force" "removed only after their retention period" \
        "DELETE FROM payroll_export WHERE id = '$exp';"
    expect_app_error "old run DELETE with children left" "violates foreign key constraint" \
        "DELETE FROM payroll_run WHERE id = '$oldrun';"
    run_app_sql "DELETE FROM payroll_export WHERE run_id = '$oldrun'; DELETE FROM payroll_run_line WHERE run_id = '$oldrun'; DELETE FROM payroll_run_input WHERE run_id = '$oldrun'; DELETE FROM payroll_run WHERE id = '$oldrun';" >/dev/null
    test "$(run_app_sql "SELECT count(*) FROM payroll_run WHERE id IN ('$run', '$oldrun');")" = "1"
    set_payroll_retention false
    run_app_sql "INSERT INTO payroll_run (id, created_by, company_id, period, preparers)
                 VALUES ('$run2', '$person_id', '$company_id', '2027-02', ARRAY['$person_id']::uuid[]);" >/dev/null
    # Cleanup bypasses the guard triggers, which only the database owner may do.
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "SET session_replication_role = replica; DELETE FROM payroll_export; DELETE FROM payroll_run_line; DELETE FROM payroll_run_input; DELETE FROM payroll_run; DELETE FROM payroll_salary; DELETE FROM payroll_pay_item; DELETE FROM person WHERE id = '$approver';" >/dev/null
    unset PGOPTIONS
}

verify_duty_grants() {
    local person_id_app=$person_id duty_id="00000000-0000-4000-8000-000000000021"
    run_app_sql "INSERT INTO my_work_duty (id, created_by, assignee_id, title, cadence, starts_on)
                 VALUES ('$duty_id', '$person_id_app', '$person_id_app', 'Open the till', 'daily', '2027-01-04');" >/dev/null
    run_app_sql "UPDATE my_work_duty SET title = 'Close the till', cadence = 'weekly', weekday = 2, updated_at = now()
                 WHERE id = '$duty_id';" >/dev/null
    test "$(run_app_sql "SELECT title FROM my_work_duty WHERE id = '$duty_id' FOR UPDATE;")" = "Close the till"
    expect_app_denied "duty DELETE" "DELETE FROM my_work_duty WHERE id = '$duty_id';"
    expect_app_denied "duty TRUNCATE" "TRUNCATE my_work_duty;"
    expect_app_denied "duty INSERT created_at" \
        "INSERT INTO my_work_duty (id, created_by, assignee_id, title, cadence, starts_on, created_at) VALUES (gen_random_uuid(), '$person_id_app', '$person_id_app', 'x', 'daily', '2027-01-04', now());"
    expect_app_denied "duty UPDATE created_by" "UPDATE my_work_duty SET created_by = created_by WHERE id = '$duty_id';"
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM my_work_duty;" >/dev/null
}

verify_occurrence_grants() {
    local duty_id="00000000-0000-4000-8000-000000000031" task_id="00000000-0000-4000-8000-000000000032"
    run_app_sql "INSERT INTO my_work_duty (id, created_by, assignee_id, title, cadence, starts_on, project_id)
                 VALUES ('$duty_id', '$person_id', '$person_id', 'Open the till', 'daily', '2027-01-04', '$task_id');" >/dev/null
    run_app_sql "UPDATE my_work_duty SET revision = revision + 1, project_id = NULL WHERE id = '$duty_id';" >/dev/null
    test "$(run_app_sql "SELECT revision FROM my_work_duty WHERE id = '$duty_id';")" = "2"
    run_app_sql "INSERT INTO my_work_occurrence (duty_id, local_date, duty_revision, task_id)
                 VALUES ('$duty_id', '2027-01-04', 2, '$task_id');" >/dev/null
    test "$(run_app_sql "SELECT task_id FROM my_work_occurrence WHERE duty_id = '$duty_id';")" = "$task_id"
    expect_app_denied "occurrence DELETE" "DELETE FROM my_work_occurrence WHERE duty_id = '$duty_id';"
    expect_app_denied "occurrence TRUNCATE" "TRUNCATE my_work_occurrence;"
    expect_app_denied "occurrence UPDATE" "UPDATE my_work_occurrence SET task_id = duty_id WHERE duty_id = '$duty_id';"
    expect_app_denied "occurrence INSERT created_at" \
        "INSERT INTO my_work_occurrence (duty_id, local_date, duty_revision, task_id, created_at) VALUES ('$duty_id', '2027-01-05', 2, '$task_id', now());"
    expect_app_denied "duty INSERT revision" \
        "INSERT INTO my_work_duty (id, created_by, assignee_id, title, cadence, starts_on, revision) VALUES (gen_random_uuid(), '$person_id', '$person_id', 'x', 'daily', '2027-01-04', 9);"
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM my_work_occurrence; DELETE FROM my_work_duty;" >/dev/null
}

verify_task_projection_grants() {
    local proj_id_1="00000000-0000-4000-8000-000000000041"
    local proj_id_2="00000000-0000-4000-8000-000000000042"
    local task_id_1="00000000-0000-4000-8000-000000000051"
    local task_id_2="00000000-0000-4000-8000-000000000052"

    # Active dated insert, update to removal marker, and direct tombstone insert.
    run_app_sql "INSERT INTO my_work_task_projection (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
                 VALUES ('$proj_id_1', '$person_id', '$company_id', '$task_id_1', 1, '$person_id', '2027-01-15', NULL);" >/dev/null
    run_app_sql "UPDATE my_work_task_projection
                 SET revision = 2, assignee_id = NULL, due_on = NULL, removed_at = now(), updated_at = now()
                 WHERE company_id = '$company_id' AND task_id = '$task_id_1';" >/dev/null
    test "$(run_app_sql "SELECT revision, assignee_id IS NULL, due_on IS NULL, removed_at IS NOT NULL FROM my_work_task_projection WHERE company_id = '$company_id' AND task_id = '$task_id_1' FOR UPDATE;")" = "2|t|t|t"

    run_app_sql "INSERT INTO my_work_task_projection (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at)
                 VALUES ('$proj_id_2', '$person_id', '$company_id', '$task_id_2', 3, NULL, NULL, now());" >/dev/null
    run_app_sql "UPDATE my_work_task_projection
                 SET revision = 4, assignee_id = '$person_id', due_on = NULL, removed_at = NULL, updated_at = now()
                 WHERE company_id = '$company_id' AND task_id = '$task_id_2';" >/dev/null
    test "$(run_app_sql "SELECT revision, assignee_id, due_on IS NULL, removed_at IS NULL FROM my_work_task_projection WHERE company_id = '$company_id' AND task_id = '$task_id_2';")" = "4|$person_id|t|t"

    expect_app_denied "task projection DELETE" "DELETE FROM my_work_task_projection WHERE company_id = '$company_id' AND task_id = '$task_id_1';"
    expect_app_denied "task projection TRUNCATE" "TRUNCATE my_work_task_projection;"
    expect_app_denied "task projection SELECT id" "SELECT id FROM my_work_task_projection;"
    expect_app_denied "task projection SELECT created_at" "SELECT created_at FROM my_work_task_projection;"
    expect_app_denied "task projection SELECT updated_at" "SELECT updated_at FROM my_work_task_projection;"
    expect_app_denied "task projection SELECT created_by" "SELECT created_by FROM my_work_task_projection;"
    expect_app_denied "task projection INSERT created_at" \
        "INSERT INTO my_work_task_projection (id, created_by, company_id, task_id, revision, assignee_id, created_at) VALUES (gen_random_uuid(), '$person_id', '$company_id', gen_random_uuid(), 1, '$person_id', now());"
    expect_app_denied "task projection INSERT updated_at" \
        "INSERT INTO my_work_task_projection (id, created_by, company_id, task_id, revision, assignee_id, updated_at) VALUES (gen_random_uuid(), '$person_id', '$company_id', gen_random_uuid(), 1, '$person_id', now());"
    expect_app_denied "task projection UPDATE id" "UPDATE my_work_task_projection SET id = id WHERE company_id = '$company_id';"
    expect_app_denied "task projection UPDATE created_at" "UPDATE my_work_task_projection SET created_at = now() WHERE company_id = '$company_id';"
    expect_app_denied "task projection UPDATE created_by" "UPDATE my_work_task_projection SET created_by = created_by WHERE company_id = '$company_id';"
    expect_app_denied "task projection UPDATE company_id" "UPDATE my_work_task_projection SET company_id = company_id WHERE company_id = '$company_id';"
    expect_app_denied "task projection UPDATE task_id" "UPDATE my_work_task_projection SET task_id = task_id WHERE company_id = '$company_id';"

    local proj_privs
    proj_privs=$("$real_psql" -XAt -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "
        SELECT
            has_table_privilege('app', 'my_work_task_projection', 'DELETE'),
            has_table_privilege('app', 'my_work_task_projection', 'TRUNCATE'),
            has_column_privilege('app', 'my_work_task_projection', 'id', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'created_at', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'updated_at', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'created_by', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'company_id', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'task_id', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'revision', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'assignee_id', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'due_on', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'removed_at', 'SELECT'),
            has_column_privilege('app', 'my_work_task_projection', 'id', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'created_at', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'updated_at', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'created_by', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'company_id', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'task_id', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'revision', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'assignee_id', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'due_on', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'removed_at', 'INSERT'),
            has_column_privilege('app', 'my_work_task_projection', 'id', 'UPDATE'),
            has_column_privilege('app', 'my_work_task_projection', 'created_at', 'UPDATE'),
            has_column_privilege('app', 'my_work_task_projection', 'updated_at', 'UPDATE'),
            has_column_privilege('app', 'my_work_task_projection', 'created_by', 'UPDATE'),
            has_column_privilege('app', 'my_work_task_projection', 'company_id', 'UPDATE'),
            has_column_privilege('app', 'my_work_task_projection', 'task_id', 'UPDATE'),
            has_column_privilege('app', 'my_work_task_projection', 'revision', 'UPDATE'),
            has_column_privilege('app', 'my_work_task_projection', 'assignee_id', 'UPDATE'),
            has_column_privilege('app', 'my_work_task_projection', 'due_on', 'UPDATE'),
            has_column_privilege('app', 'my_work_task_projection', 'removed_at', 'UPDATE');
    ")
    test "$proj_privs" = "f|f|f|f|f|f|t|t|t|t|t|t|t|f|f|t|t|t|t|t|t|t|f|f|t|f|f|f|t|t|t|t"

    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM my_work_task_projection;" >/dev/null
}

verify_automation_grants() {
    local rule_id="00000000-0000-4000-8000-000000000061" run_id="00000000-0000-4000-8000-000000000062"
    local dead_id="00000000-0000-4000-8000-000000000063"
    run_app_sql "INSERT INTO automation_rule (id, created_by, company_id, name, enabled, trigger_event, conditions, steps)
                 VALUES ('$rule_id', '$person_id', '$company_id', 'Chase', true, 'task.overdue', '[]', '[{\"action\":\"create_task\"}]');" >/dev/null
    run_app_sql "UPDATE automation_rule SET name = 'Chase more', enabled = false, revision = revision + 1, updated_at = now() WHERE id = '$rule_id';" >/dev/null
    run_app_sql "INSERT INTO automation_run (id, created_by, company_id, rule_id, trigger_key)
                 VALUES ('$run_id', '$person_id', '$company_id', '$rule_id', 'event-1');" >/dev/null
    run_app_sql "UPDATE automation_run SET status = 'failed', error_code = 'denied', failed_step = 0, updated_at = now() WHERE id = '$run_id';" >/dev/null
    run_app_sql "INSERT INTO automation_dead_letter (id, created_by, company_id, run_id, rule_id, error_code)
                 VALUES ('$dead_id', '$person_id', '$company_id', '$run_id', '$rule_id', 'denied');" >/dev/null
    run_app_sql "UPDATE automation_dead_letter SET dismissed_at = now(), dismissed_by = '$person_id' WHERE id = '$dead_id';" >/dev/null
    expect_app_denied "rule DELETE" "DELETE FROM automation_rule WHERE id = '$rule_id';"
    expect_app_denied "rule TRUNCATE" "TRUNCATE automation_rule;"
    expect_app_denied "rule UPDATE company" "UPDATE automation_rule SET company_id = company_id WHERE id = '$rule_id';"
    expect_app_denied "run DELETE" "DELETE FROM automation_run WHERE id = '$run_id';"
    expect_app_denied "run UPDATE rule" "UPDATE automation_run SET rule_id = rule_id WHERE id = '$run_id';"
    expect_app_denied "run INSERT status" \
        "INSERT INTO automation_run (id, created_by, company_id, rule_id, trigger_key, status) VALUES (gen_random_uuid(), '$person_id', '$company_id', '$rule_id', 'event-2', 'succeeded');"
    expect_app_denied "dead letter DELETE" "DELETE FROM automation_dead_letter WHERE id = '$dead_id';"
    expect_app_denied "dead letter UPDATE code" "UPDATE automation_dead_letter SET error_code = 'x' WHERE id = '$dead_id';"
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -c "DELETE FROM automation_dead_letter; DELETE FROM automation_run; DELETE FROM automation_rule;" >/dev/null
}

# True/false answers for a list of privilege checks, as "t|f|..." in the order given.
privileges() {
    "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -At -c "SELECT $1;"
}

verify_marketing_grants() {
    # Consent rows are withdrawn, never deleted; suppression is permanent (decision 0024).
    test "$(privileges "has_table_privilege('app', 'marketing_permission', 'DELETE'),
        has_table_privilege('app', 'marketing_permission', 'TRUNCATE'),
        has_column_privilege('app', 'marketing_permission', 'identifier_hash', 'UPDATE'),
        has_column_privilege('app', 'marketing_permission', 'withdrawn_at', 'UPDATE'),
        has_table_privilege('app', 'marketing_suppression', 'DELETE'),
        has_table_privilege('app', 'marketing_suppression', 'TRUNCATE'),
        has_table_privilege('app', 'marketing_suppression', 'UPDATE'),
        has_column_privilege('app', 'marketing_suppression', 'identifier_hash', 'UPDATE'),
        has_column_privilege('app', 'marketing_suppression', 'reason', 'INSERT')")" = "f|f|f|t|f|f|f|f|t"
}

verify_whatsapp_grants() {
    test "$(privileges "has_table_privilege('app', 'whatsapp_setting', 'DELETE'),
        has_column_privilege('app', 'whatsapp_setting', 'company_id', 'UPDATE'),
        has_column_privilege('app', 'whatsapp_setting', 'token_sealed', 'UPDATE'),
        has_table_privilege('app', 'whatsapp_template', 'DELETE'),
        has_column_privilege('app', 'whatsapp_template', 'name', 'UPDATE'),
        has_column_privilege('app', 'whatsapp_template', 'status', 'UPDATE'),
        has_table_privilege('app', 'whatsapp_contact', 'DELETE'),
        has_column_privilege('app', 'whatsapp_contact', 'phone_hash', 'UPDATE'),
        has_column_privilege('app', 'whatsapp_contact', 'phone_sealed', 'UPDATE'),
        has_column_privilege('app', 'whatsapp_contact', 'last_inbound_at', 'UPDATE'),
        has_table_privilege('app', 'whatsapp_message', 'DELETE'),
        has_table_privilege('app', 'whatsapp_message', 'TRUNCATE'),
        has_column_privilege('app', 'whatsapp_message', 'body', 'UPDATE'),
        has_column_privilege('app', 'whatsapp_message', 'direction', 'UPDATE'),
        has_column_privilege('app', 'whatsapp_message', 'status', 'UPDATE')")" = "f|f|t|f|f|t|f|f|f|t|f|f|f|f|t"
}

verify_reports_grants() {
    test "$(privileges "has_table_privilege('app', 'reports_digest_schedule', 'DELETE'),
        has_column_privilege('app', 'reports_digest_schedule', 'person_id', 'UPDATE'),
        has_column_privilege('app', 'reports_digest_schedule', 'send_at', 'UPDATE'),
        has_table_privilege('app', 'reports_digest', 'DELETE'),
        has_column_privilege('app', 'reports_digest', 'body', 'UPDATE'),
        has_column_privilege('app', 'reports_digest', 'counts', 'UPDATE'),
        has_column_privilege('app', 'reports_digest', 'status', 'UPDATE')")" = "f|f|t|f|f|f|t"
}

apply_plugin_migrations() {
    while IFS= read -r migration; do
        "$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -f "$migration" >/dev/null
    done < <(LC_ALL=C printf '%s\n' "migrations/$1"/*.sql | LC_ALL=C sort)
}

# Fresh install, before any plugin tables exist: the grants must still apply.
run_init_app
verify_role_deny_grants
verify_scheduler_grants
verify_file_grants
verify_sign_in_lock_grants
verify_outbox_grants
verify_staff_invitation_grants
verify_intake_grants
# The projects migrations arrive with a later run (install order or an update).
apply_plugin_migrations projects
run_init_app
verify_projects_grants
# The people migrations arrive with a later run too.
apply_plugin_migrations people
run_init_app
verify_people_grants
# The payroll migrations arrive with a later run too.
apply_plugin_migrations payroll
run_init_app
verify_payroll_grants
apply_plugin_migrations leads
run_init_app
verify_leads_grants
# The finance migrations arrive later too (0003 adds the recurring templates).
apply_plugin_migrations finance
run_init_app
verify_finance_grants
verify_marketing_grants
apply_plugin_migrations reports
run_init_app
verify_reports_grants
apply_plugin_migrations whatsapp
run_init_app
verify_whatsapp_grants
# The my_work migrations arrive step by step (0001 duties then 0002 projection upgrade).
"$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -f migrations/my_work/0001_duties.sql >/dev/null
run_init_app
verify_duty_grants
"$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -f migrations/my_work/0002_task_projection.sql >/dev/null
run_init_app
verify_duty_grants
verify_task_projection_grants
"$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres -f migrations/my_work/0003_duty_destination.sql >/dev/null
run_init_app
verify_duty_grants
verify_occurrence_grants
# The automation migrations arrive with a later run too.
apply_plugin_migrations automation
run_init_app
verify_automation_grants

# Repeated grants for upgrades must revoke broader privileges and stay idempotent
verify_disposable_connection
"$real_psql" -X -v ON_ERROR_STOP=1 --username postgres --dbname postgres >/dev/null <<'SQL'
GRANT INSERT, UPDATE, TRUNCATE ON role_deny TO app;
GRANT ALL ON finance_recurring, finance_recurring_line TO app;
GRANT ALL ON projects_project, projects_member, projects_task, projects_checklist_item, projects_comment, projects_time_log, projects_attachment TO app;
GRANT ALL ON people_employee, people_attendance, people_leave_type, people_holiday, people_leave_balance, people_leave_request, people_approval_link, people_document TO app;
GRANT ALL ON payroll_pay_item, payroll_salary, payroll_run, payroll_run_input, payroll_run_line, payroll_export, payroll_retention_erasure TO app;
GRANT ALL ON intake_source, intake_delivery TO app;
GRANT ALL ON leads_intake_target TO app;
GRANT ALL ON leads_pipeline, leads_stage, leads_source, leads_lead, leads_duplicate, leads_contact TO app;
GRANT ALL ON marketing_permission, marketing_suppression TO app;
GRANT ALL ON reports_digest_schedule, reports_digest TO app;
GRANT ALL ON whatsapp_setting, whatsapp_template, whatsapp_contact, whatsapp_message TO app;
GRANT ALL ON my_work_duty, my_work_task_projection, my_work_occurrence, scheduler_delegation, file_object TO app;
GRANT ALL ON outbox_message TO app;
GRANT ALL ON staff_invitation TO app;
GRANT ALL ON automation_rule, automation_run, automation_dead_letter TO app;
GRANT UPDATE (file_quota_bytes) ON company TO app;
SQL
run_init_app
verify_role_deny_grants
verify_scheduler_grants
verify_file_grants
verify_sign_in_lock_grants
verify_outbox_grants
verify_staff_invitation_grants
verify_intake_grants
verify_duty_grants
verify_occurrence_grants
verify_task_projection_grants
verify_projects_grants
verify_people_grants
verify_payroll_grants
verify_leads_grants
verify_automation_grants
verify_marketing_grants
verify_reports_grants
verify_whatsapp_grants
verify_finance_grants

echo "Verified least-privilege role_deny, my_work duty, my_work task projection, scheduler delegation, file object, projects, people, payroll, leads, finance, automation, marketing consent, reports and whatsapp grants on fresh install and upgrade."
