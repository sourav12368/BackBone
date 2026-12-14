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

## Q4 - 2026-12-14 - M1

**Question** Should sign-in hold locks during password hashing? Should sign-out block all writes?

**Gemini** Bound blocking Argon2id work with a semaphore outside the pool, including dummy verification for unknown users. Recheck the active person, hash and encrypted seed with a person row lock and advance the step atomically. Share the advisory lock and lock the session row for ordinary writes so sign-out can delete just that session. Rate limit attempts, omit IPs and use Secure, HttpOnly, host-only cookies with SameSite=Lax.

**Decision** Adopt the concurrency model and use SameSite=Strict as required by SECURITY.md. See [0016](../decisions/0016-session-locks.md).

## Q5 - 2026-12-14 - M1

**Question** Should the single-process service throttle sign-in using persistent rows or bounded in-memory counters?

**Gemini** Keep counters in memory. Add an ephemeral keyed client address digest to account and global limits, evict expired entries and reject missing origins.

**Decision** Use the direct peer and exact configured Origin. See [0017](../decisions/0017-login-limits.md).

## Q6 - 2026-12-14 - M1

**Question** How should conflicts between roles, group exceptions, individual access and team membership resolve?

**Gemini** Explicit denials override grants. Distinguish absent grants from off, resolve each transaction afresh and exclude archived teams. Broad memberships can expose sensitive records. Use one resolver for reads and writes and audit sensitive owner reads.

**Decision** Follow [0018](../decisions/0018-scope-precedence.md). Sensitive reads will need explicit audit actions when those records are introduced.

## Q7 - 2026-12-14 - M1

**Question** How should the compiled registry enforce live switches and dependent plugins?

**Gemini** Validate manifests and reject cycles at boot. Serialize toggles with the exclusive access lock. Enforce state in actions and worker loops as well as routes. Retain data and include disabled plugins in privacy operations.

**Decision** Follow [0019](../decisions/0019-plugin-state.md). Reject dependency conflicts with a list of blockers. Leave business screens to their own milestones.

## Q8 - 2026-12-14 - M1

**Question** Should each client theme be compiled separately or loaded by the same code at startup and in the CLI? Which validation rules apply?

**Gemini** Share a runtime loader. Check controls as well as text, preserve Fluent variables and inspect image dimensions before decoding. Remove metadata, disallow remote assets and escape displayed text.

**Decision** Adopt [0020](../decisions/0020-runtime-brand-kit.md). Limit voice overrides to static label keys.

## Q9 - 2026-12-14 - M1

**Question** Where should regional preferences live and which permissions should protect the screen and action?

**Gemini** Use company columns, require admin.settings with All on both paths and lock the company on writes. Validate in the database and application. Keep formatting reads separate, check Origin and verify a refusal writes nothing. Freeze currency changes once ledger data exists.

**Decision** Follow [0021](../decisions/0021-regional-settings.md). Avoid sensitive data in events. Revisit the currency guard before adding financial records.

## Q10 - 2026-12-14 - M1

**Question** How should the system audit unauthenticated password requests and retry email delivery?

**Gemini** Use a typed 128-bit code and encrypted outbox. Skip unknown addresses, pad response timing, attribute requests to the system and completion to the verified person. Require enrolled TOTP, supersede old codes, compare digests in constant time, claim with SKIP LOCKED, bound retries and clear ciphertext after delivery or expiry. Keep codes, addresses and IPs out of logs.

**Decision** Follow [0022](../decisions/0022-password-reset.md). A system audit has a separate actor kind so it never impersonates the account holder.

## Q11 - 2026-12-14 - M1

**Question** Should the worker start with a TLS relay or provision encrypted SMTP credentials now?

**Gemini** Use a private relay with verified implicit TLS. Fail closed without configuration, compile the sink only in tests and keep addresses and codes out of logs. Consider provider retention and hosting location.

**Decision** Adopt the relay baseline in [0022](../decisions/0022-password-reset.md). Defer authenticated providers until the worker has separate credential provisioning.

## Q12 - 2026-12-14 - M1

**Question** Should self-export include reset metadata, and how should we handle retention settings that have no scheduled enforcement?

**Gemini** Include timestamps and status only. Check erasure of active requests. Use explicit handlers for supported data types and label unenforced rules as policy only. Generic deletes could destroy audit history.

**Decision** Follow [0023](../decisions/0023-reset-export-retention.md). The reset worker enforces its own expiry. General retention enforcement remains separate work.
