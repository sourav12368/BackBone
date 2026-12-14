#!/usr/bin/env bash
# Requires the disposable, enrolled PostgreSQL 17 fixture from the Compose job.
set -euo pipefail
umask 077
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export RESTIC_REPOSITORY="$work/store" RESTIC_PASSWORD_FILE="$work/key"
export INSTALL_DATA="$work/client" RESTIC_CACHE_DIR="$work/cache"
mkdir -p "$INSTALL_DATA/files"
cp -R brand "$INSTALL_DATA/brand"
printf 'synthetic attachment\n' > "$INSTALL_DATA/files/fixture"
head -c 32 /dev/urandom | base64 > "$work/key"
restic init >/dev/null
deploy/backup.sh backup
deploy/backup.sh drill
restic restore latest --target "$work/check" >/dev/null
diff -r "$INSTALL_DATA/files" "$work/check/files"
diff -r "$INSTALL_DATA/brand" "$work/check/brand"
head -c 32 /dev/urandom | base64 > "$work/wrong"
if RESTIC_PASSWORD_FILE="$work/wrong" deploy/backup.sh drill; then exit 1; fi
find "$work/store/data" -type f -exec chmod u+w {} +
find "$work/store/data" -type f -exec truncate -s 0 {} +
if deploy/backup.sh drill; then exit 1; fi
echo 'Verified database and files. Rejected wrong key and damaged repository.'
