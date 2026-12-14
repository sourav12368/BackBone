# Architecture consultations

## Q1 - 2026-12-14 - M0

**Question** Should GET `/healthz` query Postgres or check only that the HTTP process responds?

**Gemini** Keep the response empty and omit probe access logs to avoid exposing versions, network details or addresses. Use Compose and `pg_isready` at startup. A database outage could otherwise trigger repeated restarts. Add a separate SQLx readiness check in M1.

**Decision** Follow that recommendation. See [0013](../decisions/0013-health-probes.md).

## Q2 - 2026-12-14 - M1

**Question** How should first-owner setup and concurrent permission changes be serialised?

**Gemini** Use a CLI-only bootstrap with secrets on stdin, a preallocated actor UUID and a constant unique company index. Shared row locks on a singleton can cause MultiXact overhead. Use shared transaction advisory locks before permission reads and exclusive locks for changes. Keep personal fields out of audit payloads.

**Decision** Adopt the lock protocol and bootstrap design in [0014](../decisions/0014-install-access.md).

## Q3 - 2026-12-14 - M1

**Question** Should setup enrol the owner in a pending web flow or verify the first TOTP in the terminal? How can the runner prevent HTTP callers from acquiring setup authority?

**Gemini** Use an interactive terminal, private capability and non-deserialisable input. Bind encrypted seed data to the owner UUID and field purpose, track the last accepted step and hash recovery codes. Protect terminal history, clear secret buffers and exclude personal data and secrets from audit.

**Decision** Use the terminal and private setup path in [0015](../decisions/0015-owner-enrolment.md). Defer recovery codes until the recovery workflow defines verification and revocation.
