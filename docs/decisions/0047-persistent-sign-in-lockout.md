# 0047: Lock an account after repeated failed sign-ins, in the database

- Status: Accepted
- Date: 2026-12-23
- Proposed by Claude, at the coordinator's request; accepted by the owner on 2026-12-23

## Context

SECURITY.md promises "rate limit and lockout". Decision 0017 keeps only an in-memory
one-minute window, so a restart clears it, and it left persistent lockout for hardening.
Guessing is already slowed to eight attempts a minute per account by that window.

## Decision

Count failed sign-ins for a **known, active person** in `sign_in_lock` (one row per person:
a counter, the window start and a lock time). A wrong password or a wrong authenticator code
is one failure. Ten failures inside 15 minutes lock the account for 15 minutes. While locked,
sign-in is refused even with the right password and code, with the same answer as any other
failure. A successful sign-in clears the counter. The table holds a person reference and
numbers only: no email, address or credential. An unknown address records nothing, so the
answer and the stored data do not reveal which addresses exist. Erasing a person deletes
their row. The app role gets column-level grants only.

## Consequences

- A guesser is stopped for 15 minutes after ten tries and the lock survives a restart.
- Someone who knows an address can lock that person out for 15 minutes at a time. The lock
  ends by itself and the in-memory limit already allowed eight tries a minute, so this adds a
  nuisance, not a new way in. An administrator unlock screen and an alert to the account
  holder are not built; they are the next step if this is a problem.
- The peer and global limits of decision 0017 stay in memory.
- The numbers (10, 15, 15) are constants in `core::actions::sessions`.

## Accepted trade-offs (2026-12-23)

The owner accepted the decision with its catch: someone who knows a colleague's address can lock that account out for 15 minutes at a time on purpose. The counters are written directly by the sign-in action and are not audit-logged. An administrator unlock and a notice to the account holder are not built.
