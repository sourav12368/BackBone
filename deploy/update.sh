#!/usr/bin/env bash
set -euo pipefail
umask 077
cd /opt/install/deploy
data=/var/lib/install
cfg=/etc/install
exec 8>/run/lock/private-release
flock -n 8
set -a
# shellcheck source=/dev/null
source "$cfg/site.conf"
set +a
dc() { docker compose --env-file /dev/null -f production.yml --profile ops "$@"; }
probe() {
    for path in healthz readyz; do
        dc exec -T edge wget -q -T 3 -O /dev/null "http://$1:8080/$path" || return 1
    done
}
route() {
    dc exec -T -e "UPSTREAM=$1:8080" edge caddy reload --config /etc/caddy/Caddyfile
}
served() {
    dc exec -T edge cat /config/caddy/autosave.json | python3 -c '
import json, sys
def targets(obj):
    if isinstance(obj, dict):
        if "dial" in obj:
            yield obj["dial"]
        for item in obj.values():
            yield from targets(item)
    elif isinstance(obj, list):
        for item in obj:
            yield from targets(item)
sys.exit(list(targets(json.load(sys.stdin))) != [sys.argv[1] + ":8080"])' "$1"
}
test -f "$data/installed"
python3 credentials.py check "$cfg/keys"
[[ $(docker inspect --format '{{json .Config.Cmd}}' private-install-edge-1) == *'"--resume"'* ]]
old=blue
if [[ -e $data/active ]]; then read -r old < "$data/active"; fi
case $old in blue) next=green ;; green) next=blue ;; *) exit 1 ;; esac
served "$old"
case ${1-} in
    upgrade)
        # Copy once so the verified bytes are the bytes consumed.
        tmp=$(mktemp -d)
        trap 'rm -rf -- "$tmp"' EXIT
        cp "$2"/{manifest,signature,init-app.sh} "$tmp/"
        openssl pkeyutl -verify -pubin -inkey "$cfg/release.pub" -rawin \
            -in "$tmp/manifest" -sigfile "$tmp/signature" >/dev/null
        echo "Checking signed release metadata"
        read -r tag image grants < "$tmp/manifest"
        [[ $tag == "$3" && $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
        [[ $image == "$IMAGE_REPOSITORY"@sha256:* && ${image##*:} =~ ^[a-f0-9]{64}$ ]]
        [[ $(sha256sum "$tmp/init-app.sh" | cut -d' ' -f1) == "$grants" ]]
        chmod 0444 "$tmp/init-app.sh"
        export APP_IMAGE="$image"
        echo "Pulling verified digest"
        docker pull "$image" >/dev/null
        echo "Checking active slot"
        probe "$old"
        echo "Taking pre-migration backup"
        ./install.sh backup
        # Exclude cron backup and restore jobs during migration and switching.
        exec 9>/run/lock/private-install
        flock -n 9
        # From this point the inactive slot is no longer a rollback target.
        rm -f "$data/previous"
        echo "Applying migrations and grants"
        dc run --rm --no-deps -T setup migrate
        dc run --rm -T --no-deps -v "$PWD/start.sh:/start:ro" \
            -v "$tmp/init-app.sh:/grants:ro" -v "$cfg/mounts/grant:/run/grant:ro" \
            db sh /start grants >/dev/null
        probe "$old"
        echo "Starting candidate"
        dc up -d --no-deps --force-recreate "$next"
        for _ in {1..20}; do probe "$next" && break; sleep 1; done
        ;;
    rollback)
        exec 9>/run/lock/private-install
        flock -n 9
        read -r expected < "$data/previous"
        [[ -n $expected && $(dc ps -q "$next") == "$expected" ]] ;;
    *) exit 2 ;;
esac
probe "$next"
prior=$(dc ps -q "$old")
test -n "$prior"
# Restore routing if public verification or local state publication fails.
trap 'route "$old" || echo "Check proxy routing immediately" >&2' ERR
route "$next"
served "$next"
for path in healthz readyz; do
    test "$(curl --max-time 10 -sS -o /dev/null -w '%{http_code}' "https://$DOMAIN/$path")" = 200
done
printf '%s\n' "$prior" > "$data/previous.tmp"
printf '%s\n' "$next" > "$data/active.tmp"
mv "$data/previous.tmp" "$data/previous"
mv "$data/active.tmp" "$data/active"
trap - ERR
printf 'Active slot %s after %d seconds\n' "$next" "$SECONDS"
