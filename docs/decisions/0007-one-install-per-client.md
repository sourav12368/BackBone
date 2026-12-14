# 0007: One private install per client

- Status: Accepted
- Date: 2026-12-14
- Decided by: Owner

## Context

Clients are 50 to 200 staff companies with sensitive HR and pay data. A failed update should affect one client, not all.

## Decision

Each client gets its own server, database, domain and brand kit. Updates roll out in waves with backup first and one-step rollback. Details in [DEPLOYMENT.md](../DEPLOYMENT.md).

## Consequences

Data never mixes between clients. We need an installer, a per-client version dashboard and safe, repeatable updates.
