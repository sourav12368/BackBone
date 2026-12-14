#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
set -C
password=$(openssl rand -hex 32)
app_password=$(openssl rand -hex 32)
field_key=$(openssl rand -hex 32)
sed -e "s/^POSTGRES_PASSWORD=.*/POSTGRES_PASSWORD=$password/" \
    -e "s/^FIELD_KEY=.*/FIELD_KEY=$field_key/" \
    -e "s/^APP_DB_PASSWORD=.*/APP_DB_PASSWORD=$app_password/" .env.example > .env
