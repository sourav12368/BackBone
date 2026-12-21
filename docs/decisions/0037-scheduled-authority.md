# 0037: How the scheduled authority is built

- Status: Proposed
- Date: 2026-12-20
- Decided by: Proposed by Claude, awaiting owner

## Context

ADR 0033 sets the policy for recurring duties: a private worker authority, no impersonation of a session, rechecked on every run. It does not say how the runner represents it (#259). Plugin crates depend only on core, so the authority type must live in core.

## Decision

Add `AuthorityKind::Scheduled` and an `Authority::Scheduled` variant that only a new core function `actions::run_scheduled::<A>(pool, delegation, input)` can build. `Delegation` is a core struct `{ company_id, delegator, plugin, subject, revision, destination, assignee }` read from persisted rows by the worker module, never from HTTP input. The runner reloads the duty inside the transaction and refuses unless its persisted revision, destination project and assignee still equal the delegation's, so an edited duty cannot run under an old go-ahead. An action declared `Scheduled` cannot run with a session, and a `Session` action cannot run as `Scheduled`; the existing pairing check in the runner enforces both.

The runner resolves access as the delegator, using their grants and scope as they are at that moment: the delegator must be active and not anonymised, in the delegation's company, with the action's capability, and both the scheduling and destination plugins must be on for the company. It records one audit entry whose actor is the delegator, with worker identity `scheduler` and the subject reference. No session row, cookie or hash exists in this path. Any missing or revoked piece returns `Denied` with no write.

Only the two operations named in ADR 0033 may declare `Scheduled`: the duty occurrence action and the public Projects task creation call it makes. Nothing else, including other task actions, can. The list lives in one test that fails if a third appears.

## Consequences

The scheduler can never do more than its delegator can do today. Revoking the delegator's grant, deactivating them, or switching a plugin off stops new tasks without deleting anything. Core grows one function and one variant; plugins gain no new dependencies.
