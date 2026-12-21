# 0038: Attachment metadata, quota and scan gate

- Status: Proposed
- Date: 2026-12-20
- Decided by: Proposed by Claude, awaiting owner

## Context

ADR 0034 fixes how attachment bytes are stored and says core owns the metadata (#260). It leaves the table shape, the scanner interface and the quota source open.

## Decision

Core gets `file_object(id, company_id, created_by, size_bytes, detected_type, state, storage_key, created_at, ready_at)`. `state` is `reserved`, `quarantined`, `ready` or `failed`, changed only by core actions. `storage_key` is random, server made, and never shown.

Quota is a company setting `file_quota_bytes`, default 1 GiB, changed only by company administrators. Reservation first locks the company's row (`SELECT ... FOR UPDATE`), so concurrent reservations for one company queue behind each other, then sums `reserved`, `quarantined` and `ready` sizes and refuses if the new size would exceed the quota. Reserved space is released when a reservation fails or expires.

Scanning is one function, `scan(path) -> Clean | Infected | Unavailable`. It talks to the scanner named by the `SCAN_SOCKET` setting. With the setting unset, or the scanner failing or timing out, it returns `Unavailable`, which keeps the file `quarantined`. There is no trait: with one real scanner and one fail closed default there are not two uses to justify one (AGENTS rule 8).

Promotion follows ADR 0034 in this order, all in an idempotent action: scan returns `Clean`; the verified bytes are moved from staging to their final key without replacing an existing object (hard link then unlink, or rename with no-replace); only after that succeeds is the row marked `ready`. If the final key already exists the action fails and the row stays `quarantined`. A reconcile action fails reservations older than a limit and removes only staging files that no row points to.

## Consequences

Uploads work end to end only after a scanner exists, which is the intended fail closed behaviour. The first PR ships the table, quota, reservation, staging write and the gate, with no scanner configured. Projects attachments (#136) follow on top, and the scanner socket client needs its own review.
