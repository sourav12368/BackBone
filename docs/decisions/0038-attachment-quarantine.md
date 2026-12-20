# 0038: Attachment metadata, quota and scan gate

- Status: Proposed
- Date: 2026-12-20
- Decided by: Proposed by Claude, awaiting owner

## Context

ADR 0034 fixes how attachment bytes are stored and says core owns the metadata (#260). It leaves the table shape, the scanner interface and the quota source open.

## Decision

Core gets `file_object(id, company_id, created_by, size_bytes, detected_type, state, storage_key, created_at, ready_at)`. `state` is `reserved`, `quarantined`, `ready` or `failed`, changed only by core actions. `storage_key` is random, server made, and never shown. Quota is a company setting `file_quota_bytes` with a conservative default; reservation counts `reserved`, `quarantined` and `ready` rows and refuses over quota in the same transaction.

Scanning goes through a `Scanner` trait with `scan(path) -> Clean | Infected | Unavailable`. The only built-in implementation returns `Unavailable`, so nothing becomes `ready` until an operator wires a real scanner such as a local clamd socket in a later PR. `Unavailable` keeps the file `quarantined` and never promotes it. The sweep that moves `quarantined` to `ready` or `failed` is an idempotent action and the only way to reach `ready`.

Reservation, staging write and promotion are separate actions. A reconcile action fails reservations older than a limit and deletes only staging files that no row points to.

## Consequences

Uploads work end to end only after a scanner exists, which is the intended fail closed behaviour. The first PR ships the table, reservation, staging write and the gate with the unavailable scanner. Projects attachments (#136) follow on top, and the clamd adapter needs its own review.
