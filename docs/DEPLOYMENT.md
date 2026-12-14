# Deployment

One private install per client: its own VPS (or VM), its own database, its own domain (for example `work.client.com`), its own brand kit.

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
