#!/usr/bin/env bash
# Continue the disposable installer drill with its enrolled pre-0016 database.
set -euo pipefail
[[ $RUNNER_ENVIRONMENT == github-hosted && $GITHUB_ACTIONS == true ]]
export CURL_CA_BUNDLE=/etc/install/root.crt
umask 077
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
update=/opt/install/deploy/update.sh
db() { docker exec private-install-db-1 psql -XAt -U app -d postgres -v ON_ERROR_STOP=1 -c "$1"; }
before=$(db 'SELECT id FROM company')
test -n "$before"
test "$(db "SELECT count(*) FROM information_schema.columns WHERE table_name='retention_rule' AND column_name='in_force'")" = 0

# A loopback registry and ephemeral signer keep real releases out of the drill.
repo=localhost:5000/drill
docker run -d -p 127.0.0.1:5000:5000 registry:2 >/dev/null
docker tag install-app:candidate "$repo:v1.0.0"
set -o pipefail
digest=$(docker push "$repo:v1.0.0" | awk '$2 == "digest:" { print $3 }')
[[ $digest =~ ^sha256:[a-f0-9]{64}$ ]]
image="$repo@$digest"
cp deploy/init-app.sh "$dir/"
openssl genpkey -algorithm ED25519 -out "$dir/key"
openssl pkey -in "$dir/key" -pubout -out /etc/install/release.pub
echo "v1.0.0 $image $(sha256sum "$dir/init-app.sh" | cut -d' ' -f1)" > "$dir/manifest"
upgrade() { "$update" upgrade "$dir" v1.0.0; }
if upgrade; then exit 1; fi
openssl pkeyutl -sign -rawin -inkey "$dir/key" -in "$dir/manifest" -out "$dir/signature"
echo 'tampered' >> "$dir/manifest"
if upgrade; then exit 1; fi
sed -i '$d' "$dir/manifest"
# Attachments are private to the app user. The backup must still hold them.
install -o 65532 -g 65532 -m 0600 /dev/null /var/lib/install/files/drill-attachment
last_backup() { cat /var/lib/install/backup.json; }
# The fixture repository is empty. Require backup success before migration.
if upgrade; then exit 1; fi
last_backup
last_backup | grep '"stage":"upload"' >/dev/null
test "$(db "SELECT count(*) FROM information_schema.columns WHERE table_name='retention_rule' AND column_name='in_force'")" = 0
docker run --rm -v /etc/install/mounts/repository:/password:ro -v /var/lib/install/test-store:/store \
    install-recovery:local restic --password-file /password -r /store init >/dev/null
if ! upgrade; then last_backup; exit 1; fi
docker run --rm -v /etc/install/mounts/repository:/password:ro -v /var/lib/install/test-store:/store \
    install-recovery:local restic --no-lock --password-file /password -r /store ls latest \
    | grep '/files/drill-attachment$' >/dev/null
test "$(cat /var/lib/install/active)" = green
test "$(db 'SELECT count(*) FROM retention_rule WHERE enabled IS DISTINCT FROM in_force')" = 0
docker restart private-install-edge-1 >/dev/null
curl --retry 10 --retry-all-errors --retry-delay 1 -fsS https://localhost/readyz
docker stop private-install-blue-1 >/dev/null
if "$update" rollback; then exit 1; fi
test "$(cat /var/lib/install/active)" = green
curl -fsS https://localhost/readyz
docker start private-install-blue-1 >/dev/null
for _ in {1..20}; do
    docker exec private-install-edge-1 wget -q -O /dev/null http://blue:8080/readyz && break
    sleep 1
done
"$update" rollback
test "$(cat /var/lib/install/active)" = blue
docker stop private-install-green-1 >/dev/null
curl -fsS https://localhost/readyz
test "$(db 'SELECT id FROM company')" = "$before"
db 'SELECT enabled FROM retention_rule' >/dev/null
echo 'Verified signed upgrade, migration compatibility, rollback and preserved company'
