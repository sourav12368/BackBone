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

`deploy/install.sh` (planned), idempotent, safe to re-run:

1. Checks Docker, ports, DNS; detects an existing reverse proxy and asks before changing anything.
2. Generates all secrets; never ships a default password.
3. Creates the database, runs migrations, creates the first owner from the answers given.
4. Starts app, database and proxy; gets HTTPS certificates; runs a health check.
5. Installs the nightly backup job and the weekly restore test.

## Releases and rollback

- Every release is a tagged, signed container image built by CI after all checks pass.
- **Backup first**: an update always takes a database backup before migrating.
- **Expand then contract**: migrations only add; the previous release still runs on the new schema. Removals happen one release later.
- **Blue-green**: the new version starts beside the old one; traffic switches only after health checks pass; the old one stays ready.
- **Feature flags**: a plugin or feature can be switched off without redeploying.
- **Rollback**: switch traffic back to the previous image. If a migration must be undone, restore the pre-update backup (rare, because of expand-then-contract).
- **Waves**: staging, then one pilot client, then the rest.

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
   (absolute path). Keep all keys outside both. Freeze file writes while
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
