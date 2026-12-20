# 0031: Versioned task event references

- Status: Proposed
- Date: 2026-12-20
- Proposed by Codex

## Context

The event table already has a JSON payload with an empty default. The action runner writes only the kind and subject. My Work needs to notice assignment, completion and due-date changes without reading Projects tables (#143, #145, #146).

## Decision

Keep the event ID, producer kind, task subject, actor and server time in the envelope. Add a closed Rust payload variant for task changes. Version 1 carries only a server-derived company ID and monotonic per-task revision. The producer increments the revision under the task lock and emits through the runner in the same transaction as the write and audit. Reject unknown fields or inconsistent kind, subject and company. Never include titles, names, comments, file paths or session data. Keep audit entries reference-only.

Treat events as invalidations. Resolve current state through a company-bound public Projects query. Replace the old assignment on reassignment, remove completed or deleted items and reject stale revisions. Check current viewer permissions on every read including manager scope. Group days using company time and week start. A task due yesterday comes before tasks due today.

Keep empty payloads readable. Reconcile legacy tasks via a paged public query before enabling the projection. Quarantine unknown versions for replay.

## Consequences

This adds a read per changed task. Test old rows, transaction rollback, out-of-order delivery, reassignment across teams, revoked access and foreign-company refusal. Enable readers before writers. Disable projection reads and rebuild from source to roll back.
