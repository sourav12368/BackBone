# Architecture consultations

## Q1 - 2026-12-14 - M0

**Question** Should GET `/healthz` query Postgres or check only that the HTTP process responds?

**Gemini** Keep the response empty and omit probe access logs to avoid exposing versions, network details or addresses. Use Compose and `pg_isready` at startup. A database outage could otherwise trigger repeated restarts. Add a separate SQLx readiness check in M1.

**Decision** Follow that recommendation. See [0013](../decisions/0013-health-probes.md).
