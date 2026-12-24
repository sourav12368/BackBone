#!/usr/bin/env bash
# Run as a dedicated non-root operator. Keep paths, errors and data out of logs.
set -euo pipefail
umask 077
case ${1-} in backup|drill) job=$1 ;; *) exit 2 ;; esac
stage=prepare
started=$(date +%s)
tmp=$(mktemp -d /tmp/recovery.XXXXXXXX)
exec 3>&1 >/dev/null 2>&1
finish() {
    rc=$?
    trap - EXIT
    if [[ -f "$tmp/pg/postmaster.pid" ]]; then
        pg_ctl -D "$tmp/pg" -m immediate -w stop || rc=1
    fi
    rm -rf -- "$tmp" || rc=1
    elapsed=$(( $(date +%s) - started ))
    (( elapsed >= 0 && elapsed < 7200 )) || rc=1
    printf '{"job":"%s","stage":"%s","seconds":%d,"exit":%d}\n' "$job" "$stage" "$elapsed" "$rc" >&3
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' INT TERM HUP
test "$(id -u)" != 0
: "${RESTIC_REPOSITORY:?}" "${RESTIC_PASSWORD_FILE:?}"
cd "$tmp"

if [[ $job == backup ]]; then
    stage=dump
    : "${INSTALL_DATA:?}"
    printf '%s\n' "$started" > started
    pg_dump -w -Fc -d postgres -f db.dump
    stage=files
    for dir in brand files; do
        test -d "$INSTALL_DATA/$dir" && test ! -L "$INSTALL_DATA/$dir" || exit 1
        cp -R "$INSTALL_DATA/$dir" .
        test -z "$(find "$dir" ! -type f ! -type d -print -quit)"
    done
    test -s brand/vendor.toml
    stage=upload
    restic backup --tag install db.dump started brand files
else
    stage=retrieve
    restic restore latest --tag install --verify --target "$tmp"
    test -s brand/vendor.toml && test -d files || exit 1
    read -r timestamp < started
    [[ $timestamp =~ ^[0-9]{10}$ ]]
    (( timestamp <= started && started - timestamp <= 86400 ))

    # Never inherit routing to the source cluster, even via a service file.
    stage=scratch
    unset PGHOSTADDR PGSERVICE PGSERVICEFILE PGOPTIONS PGPASSWORD PGPASSFILE
    export PGHOST="$tmp" PGPORT=5432 PGUSER=postgres PGDATABASE=postgres
    initdb -D pg -U postgres --auth-local=trust --auth-host=reject -E UTF8 --no-locale
    pg_ctl -D pg -o "-h '' -k $tmp -p 5432" -l "$tmp/log" -w start
    psql -X -v ON_ERROR_STOP=1 -c 'CREATE ROLE app NOLOGIN'
    stage=restore
    pg_restore --single-transaction -d postgres db.dump
    stage=verify
    result=$(psql -XAt -v ON_ERROR_STOP=1 <<'SQL'
SELECT (SELECT count(*) FROM company) = 1
 AND EXISTS (SELECT FROM audit_entry WHERE action = 'core.install')
 AND EXISTS (SELECT FROM credential JOIN totp USING (person_id))
 AND has_column_privilege('app','company','id','SELECT')
 AND NOT has_column_privilege('app','audit_entry','before','INSERT')
 AND NOT EXISTS (
   -- Only the delivery bookkeeping on an event may change, never what happened.
   SELECT FROM pg_attribute WHERE attrelid='event'::regclass AND attnum > 0 AND NOT attisdropped
      AND attname NOT IN ('fanned_out_at','updated_at')
      AND has_column_privilege('app',attrelid,attnum,'UPDATE'))
 AND NOT EXISTS (
   SELECT FROM person_erasure e LEFT JOIN person p ON p.id=e.person_id
   WHERE p.anonymized_at IS NULL OR p.status <> 'inactive'
      OR EXISTS (SELECT FROM credential c WHERE c.person_id=e.person_id));
SQL
)
    test "$result" = t
fi
stage=complete
