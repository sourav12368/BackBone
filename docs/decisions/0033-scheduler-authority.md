# 0033: Narrow authority for recurring duties

- Status: Accepted
- Date: 2026-12-20
- Decided by: Owner

## Context

Recurring duties create tasks without a browser session (#142). An unrestricted system actor would bypass the project and assignee checks that apply to people.

## Decision

Introduce a private worker authority restricted to the duty occurrence action and its public Projects task creation call. No HTTP input can select it. Resolve company, duty revision, authorising person, destination project and assignee from persisted records. Require explicit destination and delegation before scheduling. Recheck both plugin switches, current authorisation, membership, scope and active status at execution. Refuse missing or revoked grants. Never impersonate a session.

Use company-local dates within the inclusive duty range. Clamp monthly dates to month end. Enumerate missed dates in bounded batches after downtime. Use company, duty ID and local date as a unique occurrence key, independent of retries and clock changes. Persist the key with task creation in a single runner transaction or require the public action to return the existing task for the same key on retry. Reject mismatched reuse. Audit each committed action once with worker identity and duty reference.

## Consequences

Duties missing a project remain unscheduled pending configuration. Test competing workers, restarts, leap years, repeated or missing local hours, end dates and revocation with no writes on refusal. Turn off scheduling to roll back without deleting occurrences.
