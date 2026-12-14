# Deployment

One private install per client: its own VPS (or VM), its own database, its own domain (for example `work.client.com`), its own brand kit.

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

## Backups

Nightly encrypted database and file backups copied off the server; 30 daily and 12 monthly kept. A weekly automated restore into a scratch database reports pass or fail. Targets: lose at most 24 hours (minutes with WAL archiving), back within 2 hours.

## Monitoring

Health endpoint, uptime alerts, disk and backup alerts, error tracking with personal data scrubbed, per-client version dashboard for the Backbone team.
