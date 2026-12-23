#!/usr/bin/env bash
# Disposable hosted VM only. Never install a test identity on an existing host.
set -euo pipefail
[[ $RUNNER_ENVIRONMENT == github-hosted && $GITHUB_ACTIONS == true ]]
[[ ! -e /etc/install && ! -e /var/lib/install && ! -e /opt/install ]]
install -d -m 0700 /opt/install /etc/install /var/lib/install /etc/install/ssh
cp -R deploy /opt/install/
cp -R brand /var/lib/install/
cd /etc/install
umask 077
openssl rand -hex 32 > repository
age-keygen -o identity 2>/dev/null
age-keygen -y identity > recipient
cat > site.conf <<'EOF'
DOMAIN=localhost
SERVER_IP=127.0.0.1
BRAND_KIT=default
APP_IMAGE=install-app:local
RESTIC_REPOSITORY=rest:http://store:8000/
EOF
if [[ -n ${1:-} ]]; then
    # The old app needs the matching grants before migration 0016.
    cp "$1/deploy/init-app.sh" /opt/install/deploy/init-app.sh
    chmod 0644 /opt/install/deploy/init-app.sh
    install -d -o 999 -m 0700 /var/lib/install/test-store
    sed -i '/^  recovery:/,$ { /    volumes:/a\      - /var/lib/install/test-store:/store
    }' /opt/install/deploy/production.yml
    sed -i 's|^RESTIC_REPOSITORY=.*|RESTIC_REPOSITORY=/store|' site.conf
    echo IMAGE_REPOSITORY=localhost:5000/drill >> site.conf
fi
installer=/opt/install/deploy/install.sh
python3 -m http.server 80 --bind 127.0.0.1 --directory /var/empty >/dev/null 2>&1 &
listener=$!
sleep 1
if script -qec "$installer" /dev/null; then exit 1; fi
kill "$listener"
wait "$listener" || true
# The conflicting process must have released the port before enrolment.
test -z "$(ss -H -ltn '( sport = :80 or sport = :443 )')"
test ! -e keys
# Resume after credential provisioning. Trust only this disposable local CA.
python3 /opt/install/deploy/credentials.py init /etc/install/keys recipient
cp keys/manifest expected
export CURL_CA_BUNDLE=/etc/install/root.crt
(
    until docker cp private-install-edge-1:/data/caddy/pki/authorities/local/root.crt "$CURL_CA_BUNDLE" 2>/dev/null; do sleep 1; done
) &
ca=$!
cd - >/dev/null
if ! python3 scripts/check-install.py --vps; then
    kill "$ca" 2>/dev/null || true
    docker ps -a --filter label=com.docker.compose.project=private-install --format '{{.Names}} {{.State}}'
    exit 1
fi
wait "$ca"
db() { docker exec private-install-db-1 psql -XAt -U postgres -v ON_ERROR_STOP=1 -c "$1"; }
before=$(db 'SELECT id FROM company')
test -n "$before"
script -qec "$installer" /dev/null
test "$(db 'SELECT id FROM company')" = "$before"
test "$(db "SELECT count(*) FROM audit_entry WHERE action='core.install'")" = 1
test "$(db 'SELECT count(*) FROM person_role JOIN role ON role.id=role_id WHERE superadmin')" = 1
cmp /etc/install/expected /etc/install/keys/manifest
test "$(grep -c /deploy/install.sh /etc/cron.d/private-install)" = 2
curl -fsS https://localhost/readyz
for service in db blue clamd; do test -z "$(docker port "private-install-$service-1")"; done
test "$(docker inspect --format '{{.State.Running}}' private-install-clamd-1)" = true
