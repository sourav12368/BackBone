# Deployment

One private install per client: its own VPS (or VM), its own database, its own domain (for example `work.client.com`), its own brand kit.

## TLS and trusted proxy runbook

Use one direct Internet edge per EU VPS. No other load balancer, CDN or
trusted forwarding range is configured. Build the non-root proxy with
`docker build -t edge - < deploy/proxy.Dockerfile`. It pins Caddy and the
Apache-2.0 rate-limit module. Run the isolated test in
`.github/workflows/proxy.yml` before installing it.

1. Confirm both DNS address families point only at this host. Restrict SSH
   to operators with keys, enable security updates and allow inbound TCP
   80 and 443. Do not publish the database, app or Caddy admin port. Use
   a private app network shared only with the proxy. Disable any Docker
   address translation that hides original client IPs or refuse rollout.
2. Mount `deploy/Caddyfile` at `/etc/caddy/Caddyfile` read-only and persist
   private volumes at `/data` and `/config`, writable by UID 65532. Set
   `DOMAIN` to a validated DNS name and `UPSTREAM` to the private app
   address (default `blue:8080`). Set the app's `PUBLIC_ORIGIN` to the
   exact HTTPS origin without a trailing slash. Leave port overrides unset.
3. Check `caddy validate --config /etc/caddy/Caddyfile` inside the proxy.
   Caddy obtains and renews the certificate. Verify the HTTP redirect,
   public certificate chain, HSTS, CSP, `/healthz` and `/readyz` from
   outside. Monitor expiry and rehearse renewal against a staging CA.
   On failure keep the app private and return to the last validated config.
4. Use two external test addresses to repeat the container test. Prove the
   upstream sees a single client address and unchanged Origin. Confirm
   private ports are inaccessible and proxy failures leak no request data.

Each peer gets 60 attempts per minute across authentication routes and a
separate export budget. Restart clears these in-memory limits. Raw proxy
logs are disabled. Use independent probes for failures. **Go-live remains
blocked** until the app trusts the single forwarded address exclusively
from this proxy. Today its own limits count the proxy socket for all users
([decision 0017](decisions/0017-login-limits.md)). Verify both layers on
sign-in, recovery and exports before approval.

## Environments

| Environment | Purpose |
| --- | --- |
| `dev` | Each developer or agent, local Docker Compose |
| `staging` | Shared test install with anonymised sample data; every release lands here first |
| `client-<name>` | One per client; updated in waves after staging passes |

## Install

Use a fresh Debian or Ubuntu EU host per client. Run only after the backup,
proxy and credentials components in #89, #91 and #92 are present. Prove on
staging before a pilot. Keep public traffic restricted until all gates pass.

1. Require SSH keys, automatic security updates, encrypted disks, a host
   firewall and provider rules exposing only restricted SSH and web ports
   80 and 443. Install Docker Engine with Compose v2, Python 3, age, cron,
   curl and iproute2. Check all DNS records and remove stale IPv6 entries.
   An existing proxy requires operator intervention. The installer never
   takes over occupied ports.
2. Place the reviewed deploy directory at `/opt/install/deploy` under root
   control. Build `install-edge:local` and `install-recovery:local` with
   `docker build -t <tag> - < <Dockerfile>` using the proxy and recovery
   Dockerfiles respectively. Preload the verified application digest.
   Put the brand tree in `/var/lib/install/brand`, readable by UIDs 65532
   and 999. Create `/etc/install` root-only, mode 0700.
3. Put the verified public recipient in `/etc/install/recipient`, the
   independently escrowed restic password in `/etc/install/repository`
   and restricted SFTP credentials, config and pinned known_hosts under
   `/etc/install/ssh` readable only by UID 999. Initialise the offsite
   repository once. Use a root-owned 0600 shell file `/etc/install/site.conf`
   with only these non-secret settings, replacing all examples.

   ```sh
   DOMAIN=work.example.org
   SERVER_IP=192.0.2.1
   BRAND_KIT=default
   APP_IMAGE=registry.example.org/private/app@sha256:REPLACE
   RESTIC_REPOSITORY=sftp:backup:/repo
   ```

4. Run `sudo /opt/install/deploy/install.sh` from a private terminal. Enrol
   the first owner with their authenticator. Save the escrow and independent
   manifest as described in the security guide. Confirm HTTPS and readiness,
   then run the same command again. It checks the existing store, operator
   settings and owner. Never run initial setup to replace a lost install.
   Keep the host isolated on error. Repair the reported prerequisite and
   retry with the original configuration. Use recovery after data loss.
5. Run the script with `backup` then `drill`. Check exit status and
   `/var/lib/install/{backup,drill}.json`. Cron repeats these nightly at
   01:00 and Sundays at 05:00 host time. Verify alert delivery and repeat
   a timed offsite restore. For credential rotation stop the stack, update
   role passwords and refresh the private mount copies before recreating it.

The installer workflow uses disposable containers on a clean Linux runner,
including a real TOTP enrolment and a private test CA. It checks a port
conflict, partially provisioned keys, two runs, owner count, database
identity, schedule and private ports. Public issuance and offsite retrieval
still require the staging host.

## Releases and rollback

- Every release is a tagged, signed container image built by CI after all checks pass.
- **Backup first**: an update always takes a database backup before migrating.
- **Expand then contract**: migrations only add; the previous release still runs on the new schema. Removals happen one release later.
- **Blue-green**: the new version starts beside the old one; traffic switches only after health checks pass; the old one stays ready.
- **Feature flags**: a plugin or feature can be switched off without redeploying.
- **Rollback**: switch traffic back to the previous image. If a migration must be undone, restore the pre-update backup (rare, because of expand-then-contract).
- **Waves**: staging, then one pilot client, then the rest.

### Publish and switch a release

1. Protect the production-release environment, tags and main branch.
   Confirm the container package is private. Keep an Ed25519 signing key
   in the environment secret RELEASE_ED25519. Pin its independently
   authenticated public PEM at `/etc/install/release.pub` on the VPS.
   Require OpenSSL 3, a read-only registry login and the expected repository
   without a tag in IMAGE_REPOSITORY in the private site configuration.
2. After all required checks pass, tag that main commit with a version such
   as `v1.2.3`. Run the private release workflow from main for that tag.
   It checks main CI, builds the image and signs a manifest binding the tag,
   immutable registry digest and database grant script. Keep the signed
   artifact with the release. Never choose the signer from the download.
3. Test the actual previous and candidate releases on isolated staging.
   Confirm old and new restricted-role queries and worker behaviour on the
   expanded schema. The current Compose services run cleanup only. Keep
   outbound delivery disabled during overlap. If workers have external
   effects, stop rollout until single-worker operation is verified.
4. Use the reviewed production Compose file and installer with persistent
   proxy configuration. Before the first upgrade of an existing blue install,
   recreate just the edge with the new resume command and check HTTPS.
   Keep the root-owned deploy directory in place. Extract the signed bundle
   to a separate directory. Freeze file writes and run
   `sudo /opt/install/deploy/update.sh upgrade /secure/release v1.2.3`.
   Check the backup result, active slot, public readiness and a normal
   signed-in workflow. Record the digest and elapsed time. Proceed to one
   pilot and subsequent waves only after owner approval.
5. On regression run `sudo /opt/install/deploy/update.sh rollback`.
   This checks the retained container identity and health, reloads the
   proxy and leaves the expanded schema intact. Confirm traffic and data.
   Preserve both containers and the proxy configuration volume. After the
   first switch, use the updater for subsequent releases. A fresh Compose
   up or a manual proxy reload with defaults can route to the wrong slot.
   If interrupted, compare the active marker under `/var/lib/install` with
   the saved proxy upstream and inspect both containers before retrying.
   If neither release is safe, isolate traffic and workers and follow the
   recovery runbook below. Never apply a reverse migration to live data.

The installer CI drill starts with the revision before migration 0016.
It tests rejection of unsigned and modified manifests, failed backup,
both retention columns under the restricted role, proxy restart, refusal
of an unhealthy rollback target and switch-back with the company intact.
It uses a disposable registry and keys. Always repeat for the actual pair.

## Backups

Nightly encrypted database and file backups copied off the server; 30 daily and 12 monthly kept. A weekly automated restore into a scratch database reports pass or fail. Targets: lose at most 24 hours (minutes with WAL archiving), back within 2 hours.

### Encrypted backup and recovery drill

1. Use a dedicated non-root operator, PostgreSQL 17 tools and restic. Build
   `docker build -t recovery - < deploy/recovery.Dockerfile` and mount
   `deploy/` read-only at `/ops/deploy`. Use an encrypted scratch volume
   at `/tmp` sized for the dump, files and restored database.
2. Provision a separate EU SFTP repository per install. Pin the SSH host key,
   restrict the SSH identity to this repository and protect older snapshots
   with independent provider-side immutability. Set `RESTIC_REPOSITORY` to
   `sftp:backup:/repo` and `RESTIC_PASSWORD_FILE` to an absolute, private
   mount. Escrow the password separately. Run `restic init` once on an empty
   repository. Never initialise a replacement after an access failure.
3. Mount only the install's `brand/` and `files/` under `INSTALL_DATA`
   (absolute path). Attachments are readable only by the app user, so
   `deploy/install.sh` gives its backup job `CAP_DAC_READ_SEARCH` and no other
   added right. Keep all keys outside both. Freeze file writes while
   capturing the database and files. Set private `PGHOST`, `PGUSER` and
   `PGPASSFILE` for a complete dump of the postgres database. Schedule
   `deploy/backup.sh backup` nightly and before every update. Schedule
   `deploy/backup.sh drill` weekly without source credentials. Set a two-hour
   job timeout, alert on nonzero exit or missing completion and destroy
   scratch storage even after an interrupted job.
4. The drill verifies restored file bytes, snapshot age, a real database
   restore, owner credentials, audit permissions and in-snapshot erasures.
   It prints only stage, elapsed seconds and status. On failure preserve the
   last good copy, check capacity and credentials, then repeat in isolation.
   CI runs `scripts/check-backup.sh` against the disposable enrolled install,
   including wrong-key and corruption tests. Time an offsite drill at client
   scale before approving the recovery targets.

For disaster recovery stop traffic and workers. On an isolated replacement,
use `restic restore <approved-snapshot-id> --verify --target <empty-directory>`.
Create the non-login app role in an empty cluster, restore `db.dump` with
`pg_restore --single-transaction -d postgres`, reapply restricted grants and
recover the original field key and files. Check owner access and revoke old
sessions and reset requests through approved actions. Reconcile the full
independent erasure ledger through the outage, replay erasures via actions
and verify the results before traffic. **Keep offline** if history or replay
is unavailable. The drill cannot discover later erasures from a snapshot.

Do not enable pruning until the owner reconciles the retention above with
the 35 days in [decision 0025](decisions/0025-erasure-safeguards.md).
Record the chosen policy and verify expiry on staging before go-live.

## Monitoring

Health endpoint, uptime alerts, disk and backup alerts, error tracking with personal data scrubbed, per-client version dashboard for the Backbone team.

### Install the probes

Run `deploy/monitor.py` once per minute on the VPS and separately on an
independent approved EU host. Use the following root-only 0600 file at
`/etc/install/monitor.json` on each. Set `external` to true on the independent
host. Create `/var/lib/install` privately on the external host. The local
probe needs Docker inspection rights. Keep its code and config root-owned.

```json
{"origin":"https://work.example.org","external":false}
```

Install this line in a root-owned cron file on each host.

```cron
* * * * * root /usr/bin/flock -n /run/lock/install-monitor /usr/bin/python3 /opt/install/deploy/monitor.py 2>&1 | /usr/bin/logger -t install-monitor
```

No telemetry is sent by default. After contractual approval, add a
`receiver` property with a distinct private HTTPS webhook per probe. Do
not put it in command arguments. Require the receiver to authenticate
the sender, return 2xx, suppress request logs and page on missing
heartbeats after three minutes. Send a page for each `alert` transition
and clear it on `recovered`. The `failed` list repeats current problems.
Delivery failure leaves state unacknowledged for retry. Route local
delivery and configuration errors via a second approved channel.
The local status file `/var/lib/install/monitor.json` records the running
image ID for version inventory. Keep that mapping inside each install.

| Signal | Operator response |
| --- | --- |
| Liveness, service or readiness | Compare both probes. Check TLS, active container and database separately. Halt rollout on a regression. |
| Disk below 15% free | Expand storage. Preserve backups and audit history. |
| Backup or drill | Investigate missing, failed, malformed or overdue results. Check repository access and repeat the recovery runbook. Limits are 24 hours and seven days from job start. |
| Heartbeat, delivery, configuration or state | Check host reachability, cron, file permissions, receiver availability and the last acknowledgement. Confirm a recovery event. |

Run the isolated HTTPS workflow before rollout. On staging, stop the
service and then the probe separately. Confirm a real operator receives
each alert and recovery. Record only event type and time. Never forward
raw proxy, application or database logs.

## File uploads (attachments)

Task attachments (decisions 0034 and 0038) need two settings. Without either, uploads are
refused and nothing else changes.

- `FILES_DIR`: a directory on one volume that only the app's user can use (mode `0700`). The
  app creates `staging/` and `objects/` inside it, also `0700`. Both must be on the same
  volume (the move is a same-volume atomic rename). Back it up with the database: a restored
  database without its objects leaves attachments that cannot be opened.
- `SCAN_SOCKET`: the path of a clamd unix socket the app can reach. Every file is scanned
  before anyone can open it; with no scanner, a refusing one or one that takes over 30 seconds,
  the upload is refused and the attachment is dropped (fails closed). `deploy/compose.yml` and
  `deploy/production.yml` run a clamd container sharing a socket volume, and the installer
  starts it. This is untested on a real Docker host. Check the socket, signature updates and
  an EICAR refusal before relying on uploads.

The app releases reservations that never received bytes after an hour, and every ten minutes
removes objects older than an hour that no attachment row points to (an upload that was
moved but never published). Each session may upload at most 8 files a minute; the ninth gets
a "too many" refusal. `FILES_DIR` and `SCAN_SOCKET` are not yet in `deploy/compose.yml` or
`deploy/production.yml`: the volume, the scanner container and the shared socket volume still
have to be added and drilled on a real Docker host.
