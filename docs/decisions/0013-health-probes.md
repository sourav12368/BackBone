# 0013: Separate liveness and database readiness

- Status: Accepted
- Date: 2026-12-14
- Proposed by Codex
- Accepted by the owner on 2026-12-23 ("yes" to the coordinator's question about accepting the older proposed decisions)

## Context

Compose starts two services. A transient database outage can occur while the HTTP server is healthy.

## Decision

Return an empty 200 from GET `/healthz` without access logging or database calls. Gate startup with `pg_isready` and introduce a separate SQLx-backed `/readyz` in M1.

## Consequences

Liveness stays cheap. Operators must use readiness to assess database availability.
