# M9 Deploy, backup and rollback audit

Reviewed 8632509 (`milestone/M8`) on 2026-12-23 against the M9 definition in [BUILD.md](../BUILD.md). This is a reading of `deploy/`, `docs/DEPLOYMENT.md` and the drill scripts. **None of the done-when checks could be run.** This environment has a Docker client but no Docker daemon, the installer and release drills run only as GitHub Actions jobs (`.github/workflows/installer.yml`, `release.yml`), and Actions is blocked by billing.

## Done-when checks

| Check | Verdict | Evidence |
| --- | --- | --- |
| On a fresh VM, install finishes with HTTPS | Not verified | `deploy/install.sh`, `deploy/Caddyfile`, `deploy/production.yml`; drill in `scripts/check-install.py` and `scripts/check-vps.sh`. Not run. |
| An update to a version with a new migration keeps the previous version working | Not verified | `deploy/update.sh` (backup first, blue and green slots, health check); drill `scripts/check-release.sh` starts from the revision before migration 0016. Not run. The expand-then-contract rule is documented in `docs/DEPLOYMENT.md:100–107`. |
| Rolling back takes one command | Not verified | `deploy/update.sh rollback` (`update.sh:79`). Not run. |
| A restore test passes | Not verified | `deploy/backup.sh` (restic, `pg_restore --single-transaction`); `scripts/check-backup.sh`. Not run. |
| Files added in this build | Info | `files-init` and `clamd` services in `deploy/compose.yml` and `deploy/production.yml` for attachments (#410). Marked untested in the files themselves; I only checked that the YAML parses and the shell script passes `bash -n`. |

## Local follow-up since the audit

BUILD.md now names the backup and restore scripts. This resolves the command-name finding only. Deployment drills remain open.

## Findings

| Severity | State | Evidence and fix |
| --- | --- | --- |
| High | Open | No M9 criterion has been shown to pass. The drills are the only evidence and they have never run on hosted infrastructure while Actions is blocked. Fix: the owner restores Actions billing, or someone runs `scripts/check-install.py`, `check-release.sh` and `check-backup.sh` on a VM with Docker and records the output. Do not call M9 done until then. |
| Medium | Open | BUILD.md names `backbone backup` and `backbone restore`; the code has no such CLI commands. Backup and restore are `deploy/backup.sh`. Change the wording in BUILD.md or add the commands. |
| Medium | Open | The attachment scanner (clamd) path is unverified: check the socket path inside the container, that the app user (uid 65532) can open it, that signatures update, and that an EICAR test file is refused, as the comments in `deploy/production.yml` already say. |

## Verification and limits

The application gate on 8632509 passed (876 tests, 0 failures), but it says nothing about deployment. This audit is a reading only.
