#!/bin/sh
# Secret values enter only the target process environment.
set -eu
export DATABASE_URL FIELD_KEY PGPASSWORD APP_DB_PASSWORD
case "$1" in
    web)
        DATABASE_URL="postgres://app:$(cat /run/app)@db/postgres"
        FIELD_KEY="$(cat /run/field)"
        exec backbone ;;
    install|migrate)
        DATABASE_URL="postgres://postgres:$(cat /run/admin)@db/postgres"
        if [ "$1" = install ]; then FIELD_KEY="$(cat /run/field)"; fi
        exec backbone "$1" ;;
    grants)
        export PGHOST=db
        PGPASSWORD="$(cat /run/db-pass)"
        APP_DB_PASSWORD="$(cat /run/grant)"
        exec bash /grants ;;
    backup)
        export PGHOST=db PGUSER=postgres
        PGPASSWORD="$(cat /run/db-pass)"
        exec bash /ops/backup.sh backup ;;
    *) exit 2 ;;
esac
