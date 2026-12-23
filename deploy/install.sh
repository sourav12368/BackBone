#!/usr/bin/env bash
# One dedicated Linux host. Run from the reviewed release under /opt/install.
set -euo pipefail
umask 077
cd /opt/install/deploy
cfg=/etc/install
data=/var/lib/install
[[ $EUID == 0 && $(stat -c '%u:%a' "$cfg") == 0:700 ]]
exec 9>/run/lock/private-install
flock -n 9
set -a
# shellcheck source=/dev/null
source "$cfg/site.conf"
set +a
dc() { docker compose --env-file /dev/null -f production.yml "$@"; }
job=${1:-install}
case $job in
    backup|drill)
        python3 credentials.py check "$cfg/keys"
        args=(recovery bash /ops/backup.sh drill)
        if [[ $job == backup ]]; then
            # start.sh drops root before the backup itself runs.
            args=(--user 0:0 -v "$cfg/mounts/db:/run/db-pass:ro" -v "$PWD/start.sh:/start:ro"
                  -v "$data/brand:/client/brand:ro" -v "$data/files:/client/files:ro"
                  recovery sh /start backup)
        fi
        rc=0
        timeout 7200 docker compose --env-file /dev/null -f production.yml run --rm -T \
            --no-deps "${args[@]}" >"$data/$job.tmp" 2>/dev/null || rc=$?
        mv "$data/$job.tmp" "$data/$job.json"
        exit "$rc" ;;
    install)
        # After the first release switch the slot manager owns both images.
        exec 8>/run/lock/private-release
        flock -n 8
        if [[ -e $data/active ]]; then
            echo 'Use update.sh for this upgraded install.' >&2
            exit 1
        fi ;;
    *) exit 2 ;;
esac

[[ -t 0 && -t 1 && $DOMAIN =~ ^[a-z0-9][a-z0-9.-]+$ && $BRAND_KIT =~ ^[a-z0-9_-]+$ ]]
[[ -s $data/brand/vendor.toml && -d $data/brand/$BRAND_KIT && -s $cfg/repository ]]
echo "Installer step preflight"
docker info >/dev/null
dc config -q
systemctl is-active --quiet cron
[[ $(getent ahostsv4 "$DOMAIN" | awk '{print $1}' | sort -u) == "$SERVER_IP" ]]
edge=$(dc ps -q edge)
if [[ -z $edge ]]; then
    listeners=$(ss -H -ltn '( sport = :80 or sport = :443 )')
    if [[ -n $listeners ]]; then
        echo 'Web port occupied. Have the operator resolve the existing proxy first.' >&2
        exit 1
    fi
fi
# Never treat a missing database or lost key store as a first install.
if [[ -f $data/installed ]]; then
    cmp -s "$data/installed" "$cfg/site.conf"
    test -s "$data/pg/PG_VERSION"
fi
echo "Installer step credentials"
if [[ -e $data/pg/PG_VERSION || -e $cfg/keys ]]; then
    python3 credentials.py check "$cfg/keys"
else
    python3 credentials.py init "$cfg/keys" "$cfg/recipient"
fi
install -d -m 0700 "$cfg/mounts"
mount_key() {
    local dest="$cfg/mounts/$3"
    if [[ -e $dest ]]; then
        cmp -s "$1" "$dest"
        [[ $(stat -c '%u:%a' "$dest") == "$2:400" ]]
    else
        install -o "$2" -m 0400 "$1" "$dest"
    fi
}
mount_key "$cfg/keys/POSTGRES_PASSWORD" 999 db
mount_key "$cfg/keys/POSTGRES_PASSWORD" 65532 admin
mount_key "$cfg/keys/APP_DB_PASSWORD" 999 grant
mount_key "$cfg/keys/APP_DB_PASSWORD" 65532 app
mount_key "$cfg/keys/FIELD_KEY" 65532 field
mount_key "$cfg/repository" 999 repository
install -d -o 999 -g 999 -m 0700 "$data/pg"
# Attachments are written by the app (uid 65532), so it owns the directory; install -d fixes an older
# install that created it for the database user.
install -d -o 65532 -g 65532 -m 0700 "$data/files"
echo "Installer step database"
dc up -d --wait db
if [[ ! -f $data/installed ]]; then
    echo "Installer step migrate"
    dc run --rm -T --no-deps setup migrate
    echo "Installer step grants"
    dc run --rm -T --no-deps -v "$PWD/start.sh:/start:ro" -v "$PWD/init-app.sh:/grants:ro" \
        -v "$cfg/mounts/grant:/run/grant:ro" db sh /start grants >/dev/null
fi
echo "Installer step enrolment"
count=$(dc exec -T db psql -XAt -U postgres -v ON_ERROR_STOP=1 -c 'SELECT count(*) FROM company')
case $count in
    0) test ! -f "$data/installed"
       dc run --rm --no-deps -v "$cfg/mounts/field:/run/field:ro" setup install ;;
    1) ;;
    *) exit 1 ;;
esac
owner=$(dc exec -T db psql -XAt -U postgres -v ON_ERROR_STOP=1 -c "
    SELECT EXISTS(SELECT FROM person_role pr JOIN role r ON r.id=pr.role_id
    JOIN person p ON p.id=pr.person_id JOIN credential c ON c.person_id=p.id
    JOIN totp t ON t.person_id=p.id WHERE r.superadmin AND p.status='active')")
test "$owner" = t
dc run --rm --no-deps -T --entrypoint backbone blue brand check
echo "Installer step https"
dc up -d blue clamd edge
for path in healthz readyz; do
    code=$(curl --retry 30 --retry-all-errors --retry-delay 2 --max-time 5 -fsS \
        -w '%{http_code}' -o /dev/null "https://$DOMAIN/$path")
    test "$code" = 200
done
schedule=/etc/cron.d/private-install
cat > "$cfg/schedule" <<'EOF'
MAILTO=""
0 1 * * * root /opt/install/deploy/install.sh backup
0 5 * * 0 root /opt/install/deploy/install.sh drill
EOF
if [[ -e $schedule ]]; then cmp -s "$cfg/schedule" "$schedule"; fi
install -m 0644 "$cfg/schedule" "$schedule"
install -m 0600 "$cfg/site.conf" "$data/installed"
echo 'Install ready'
